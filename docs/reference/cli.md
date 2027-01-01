# CLI reference

Lookup-shaped reference for every `rwv` verb. For conceptual material see the [explanation overview](../explanation/index.md); for task-shaped recipes see the [how-to guides](../how-to/index.md).

## Global options

These flags precede the subcommand and apply to all verbs.

### `-C <path>` / `--cwd <path>` — path addressing

Resolve the workspace as if `rwv` were invoked from `<path>`. Any path
*inside* a checkout works; the normal containment walk (marker, root, `$HOME`
ceiling) runs from there. Relative path arguments elsewhere on the command line
resolve against this directory, and an [external command](#external-commands)
starts in it.

A path that goes through a link names the workspace the link leads to. Where that
link stands in the place of a workweave and leads to another, `rwv land --retire`,
the `rwv land --continue` of such a landing and `rwv member remove --delete` refuse
and name both, typed with `-C` or in a shell that went there; every other verb
acts on the one it leads to.

```
rwv -C /path/to/weave status
rwv -C /path/to/workweave resolve
rwv -C /tmp/empty-dir init my-project
```

**Repetition is an error.** Passing `-C` twice (or mixing `-C` and `--cwd`)
is rejected: a command line carrying two addresses is a confused invocation
and `rwv` refuses rather than picking one.

**Workweave-name shaped arguments.** If the argument matches the
`<project>--<name>` workweave-name shape and no path exists at that location,
`rwv` emits a corrective error pointing at `-w/--workweave`. To address a
workweave by path, pass the full path to the workweave directory.

### `-w <project>--<name>` / `--workweave <project>--<name>` — name addressing

Address a registered workweave by its `<project>--<name>` identifier from
anywhere in the workspace:

```
rwv -w myproj--hotfix land --retire   # from anywhere inside the ecosystem
rwv -w myproj--hotfix status
```

- **Container-location-independent.** The name survives placement changes
  (`--dir` overrides, container migration) that would break a path-based
  address. The registry records the actual path; `-w` resolves through it.
- **Composes with `-C`.** `-C` establishes the workspace (locates the
  primary); `-w` selects the checkout within it. Use `-C` when your process
  is outside the ecosystem entirely.
- **Full form only.** The argument must be `<project>--<name>`. Both
  components must be non-empty; no path separators. The address is never
  parsed apart: each recorded (project, name) pair is rendered and matched
  against the argument, so the address means whatever the registry records.
- **Repetition is an error.** Passing `-w` twice is rejected for the same
  reason as `-C`: two addresses is a confused invocation.
- **Path-shaped argument.** If the argument contains a path separator or
  exists on disk as a path, `rwv` emits a corrective error pointing at `-C`.

Resolution: find the weave root (from `-C` or cwd walk), then match the
address against every recorded workweave, validating the match by
`.rwv-workweave` marker round-trip. An unknown address produces an
actionable error listing the recorded workweaves across the weave. Two
further refusals are possible: an address that more than one recorded pair
renders to is refused as ambiguous, and an address whose registry entry
fails the marker round-trip is refused with the mismatch named —
`rwv doctor --fix` repairs the registry side.

### `-V` / `--version` — release version

Prints `rwv <version>`, where `<version>` is the release version in semver form
(`0.24.0`). A release binary, and one `cargo install --git` builds, adds the
checkout's describe (for git, `git describe`) in parentheses as build
information (`0.24.0 (v0.24.0-46-gae23167)`); a binary built from a source
archive has none. A `cargo build` or `cargo install --path` inside a checkout
of the repository says `(checkout build, no commit recorded; build with
RWV_DESCRIBE=on to record it)` instead, since the repository's
`.cargo/config.toml` sets `RWV_DESCRIBE = "off"`; `RWV_DESCRIBE=on cargo
install --path .` names the commit. `RWV_VERSION` in the
[plugin envelope](./plugin-protocol.md) and the version a clean `rwv doctor
--all` records carry the release version alone.

## The git it needs

Every verb that reads or writes a repository first asks the `git` on `PATH`
for its version, once, before doing anything else. Below git 2.43 it refuses
with [`unsupported-vcs-tool`](./refusals.md#unsupported-vcs-tool), naming the
release it found; with no `git` it can start, it refuses with
[`missing-vcs-tool`](./refusals.md#missing-vcs-tool). `rwv explain`, `rwv
completions`, `rwv setup claude`, `--help`, `--version` and an external verb
(a plugin, which rwv starts without reading a repository) run without git.

### Your git settings

Every git setting of yours stays in force, in a config file, in the environment or
given with `-c` to an alias that runs `rwv`, except those that would make rwv's git
move, delete or hide what rwv did not name. For every git rwv starts, and the gits
that git starts in turn, rwv sets aside:

- `submodule.recurse`, except where it clones, fetches or pushes, and
  `branch.<name>.mergeOptions` for the merges it makes, and the `rebase.*` settings
  that move refs, reorder, set edits aside or retry: they would move a submodule, a branch or
  a file rwv did not name;
- `diff.<driver>.textconv` and `diff.external` where rwv compares commits;
- `core.safecrlf` where rwv records `rwv.lock` and its other files or keeps edits it
  would discard.

Hooks, signing, filters, merge drivers, line endings and names stay yours.

`rwv branch set-history`, `rwv integration`, `rwv member remove`, `move`, `set-role` and
`set-recurse-submodules` and `rwv workweave set-link`, `set-copy` and `set-disposable` run a `post-commit` hook of
each project repo they commit in once everything the command writes is written. One that fails is named, with the
line that runs it again; the change stands and the exit status stays 0, as after any commit in git.

## Verbs

Verbs are listed in workflow order, the order `rwv --help` groups them in: join a project, work, take in newer work, land, publish, recover from a stopped operation, check the weave, and configure a project. The verbs that serve scripts and agent harnesses follow under [Scripting helpers](#scripting-helpers).

### `rwv` (bare)

Show current context: weave root, active project, workweave (if any), repos.

### `rwv clone <source> [<dir>] [...]`

Clone a project and each of its members at the commit its `rwv.lock` pins.

`<source>` is a URL (`https://…`, `git@…`, `file://` for a local remote) or a shorthand naming its registry, `<registry>/<owner>/<repo>` (`github/chatly/web-app`). `clone` clones the project repo from `<source>` into the current directory itself (not into a new directory named after the project, as git's own clone makes), or with `<dir>` into that directory, created when absent, and defines the lock merge driver in its config (config does not travel with a clone), reads its committed `rwv.lock`, clones every listed member repo to its canonical slot, and activates the project when none is active (`.rwv-active`, weave-root links, install hooks). A plain path, or a two-segment `<owner>/<repo>` that names no registry, refuses with `unresolvable-repo-source`, naming the three-segment shorthand with the built-in registries and the `file://` spelling. It writes no lock. A `<dir>` holding anything is refused (`occupied-bootstrap-dir`), naming it; one that is a weave already names `rwv -C <dir> clone <source>`, which clones another project into it. A clone refused before any member is cloned removes the directories it made, `<dir>` included.

Each member is born attached to the local counterpart of the branch its entry declares, at the commit the lock pins. A member the lock cannot place is cloned on that branch at the tip of the remote's branch, listed, and left for the operator to settle; the clone itself completes:

| Member | State | Printed as |
|---|---|---|
| The lock has no entry for it, or there is no `rwv.lock` | `pin` `none` | `rwv clone: <repo>: pin none` |
| The lock pins a commit no ref in the clone reaches | `pin` `unreachable` | `rwv clone: <repo>: pin unreachable` |

A member that could not be cloned at all is named with why; the project and the other members stand, the project is not activated, and the output names the two ways on: `rwv update --project <name>`, which clones what is missing, and `rwv activate <name>`, to work without it.

The project repo is in its place only once it is whole, and then each member as it has come. A clone that is cut short keeps those, and `rwv update --project <name>` brings the rest. A `post-checkout` hook of yours runs for each once it is there; one that fails is named with the line that runs it again, and the clone exits `3`.

A clone that left any member exits with status `3` ([Exit status](#exit-status)); `rwv explain pin` serves the state's page. This is the check a CI job runs for a reproducible build: a clone that exits `0` placed every member at its pin.

| Flag | Effect |
|---|---|
| `--init-manifest` | The repository holds no `rwv.toml` (an empty one included): write the skeleton `rwv.toml`, recording `--history` (required with this flag, as `rwv init` requires it) as its top-level `history`, and the lock merge driver's attribute line (`rwv.lock merge=rwv-lock`), commit those and nothing else as one commit (the first, for an empty repository), then clone as usual. A repository that already has an `rwv.toml` refuses (`inapplicable-flag`). Without the flag, a repository that has none refuses (`not-a-project`), leaving nothing on disk, and prints this exact line |
| `--allow-non-empty-dir` | Clone into a non-empty directory that is not a workspace |
| `--role <role>`, `--repo <selector>` | Clone only the members they name, in the shared selector grammar; a member left out is not listed. The choice is this run's alone: nothing records it, so the next `rwv update` clones them. A selector naming no member refuses (`selector-matched-nothing`) before any member is cloned, leaving nothing on disk |
| `-j N`, `--jobs N` | Parallel per-repo workers (default: `min(nproc, 8)`; `-j 1` for serial execution) |
| `--json` | Structured output: one JSON envelope, whatever `-j` is |
| `--no-materialize` | Skip the install hooks of the activation a clone performs; `.rwv-active` and the weave-root links are still written. With a project already active, a clone activates nothing and the flag has no effect |

`--json` emits the envelope `{ "$schema": "...", "outcomes": [...], "left": [...] }` once every repo is done, with `outcomes` sorted by repo path, whatever `-j` is, and `left` the members in the table above. A member that could not be cloned has the outcome `failed` and is not in `left`. See [JSON envelope convention](#--json-envelope-convention).

### `rwv init <name> --history <h> [--provider <registry>/<owner>] [--no-activate] [--adopt-project-repo]`

Create a new project repo at `projects/<name>/` with an `rwv.toml` that lists no members and records `--history` (`linear`, `merge` or `ff-only`) as its top-level `history`, set up the lock merge driver — `rwv.lock merge=rwv-lock` in `.gitattributes` and `merge.rwv-lock.driver` naming `rwv lock --merge-driver %O %A %B` in the project repo's config (checked by `rwv doctor` as `missing-lock-merge-driver`) — author the integration files an empty manifest implies (`<name>.code-workspace` with the default integrations), commit exactly those files (`rwv.toml`, `.gitattributes` and the integration files) as the project repo's first commit, and activate the project. `--history` is required, since the first landing that is not a fast-forward refuses while no `history` is recorded; leaving it out is a usage error whose usage line names the three values. With `--no-activate`, the project is created without being selected: `.rwv-active` and the weave-root links stay as they were, and the first next step printed is `rwv activate <name>`. A new project starts with nothing for `rwv doctor` to report and nothing to commit by hand; `init` pushes nothing. It refuses before writing anything when no commit author is configured, and where a commit hook refuses the commit, nothing of the project is left: `projects/<name>/` is there once the project is whole, never before. Re-running `init` for an existing project refuses (`project-dir-occupied`) and commits nothing; where `projects/<name>/` holds a repository with no `rwv.toml`, the refusal names `--adopt-project-repo`. With `--provider`, adds a remote with the project repo's URL and records it as the project repo's url remote.

`--adopt-project-repo` makes the repository already at `projects/<name>/`, which holds no `rwv.toml`, the project instead of creating one: it writes the skeleton `rwv.toml`, the first `rwv.lock` and the lock merge driver's attribute line into it, commits those and the integration files, records the branch it is on as `declared`, all of it or nothing, and activates the project (when no project is active). What you have not committed stays so: of `.gitattributes` and `<name>.code-workspace` the commit takes rwv's part alone. Where there is no repository there, or it holds an `rwv.toml` already, it refuses (`inapplicable-flag`); where the repository has no commit yet, it refuses (`repo-without-commits`) and prints the line that makes one. It is the way out for a project directory holding a repository and no `rwv.toml`: adopt the repository, then declare each member with `rwv member add --adopt <path> --role <role>`.

`init` acts on the directory it runs in. In an **empty directory** outside any weave it bootstraps that directory as a weave root and creates the project inside it; in a non-empty directory outside any weave it refuses (`occupied-bootstrap-dir`). At the root of an existing weave (or with `-C <root>`) it adds the project to that weave. Anywhere else inside a weave, including a subdirectory of one and any directory of a workweave, it refuses (`init-inside-weave`) before writing anything and prints both spellings, each with the run's own `--history`: `rwv init <name> --history <h>` from an empty directory outside any weave, and `rwv -C <weave-root> init <name> --history <h>` to add the project to the existing weave. A workweave holds one project, so a new project always goes to the primary weave. It never walks up to create the project in an enclosing weave.

When it finishes, `init` prints the next steps for the new project: `rwv member add <url>` and `rwv workweave create <name>`, after `rwv activate <name>` where `--no-activate` left it unselected.

A project that already exists on a remote comes from [`rwv clone <source>`](#rwv-clone-source-dir-), the one verb that takes a project from a remote.

### `rwv adopt <weave>/projects/<name>... | --continue [--json]`

Move projects of another weave into this one, each named by its directory in that weave's primary. The weave `adopt` runs in is the destination: its primary, when run inside a workweave. Several projects may be named, all from one weave. Everything below is judged before anything moves, and a refusal moves nothing. `adopt` is an operation: its record stands at this weave's root and a lease at the other weave and at each of the project's workweaves, so a run that stops partway is finished by `rwv adopt --continue` or put back whole by `rwv abort`, from any of them, and an operation already holding one of them refuses (`op-in-progress`).

- **Member clones move** to the same member path here, so what a clone holds that no remote has (edits, local branches, what it set aside, restore points) comes with it. A rename moves it; where the weaves are on different filesystems the clone is copied, the copy is read back against the original, and only then is the original removed. A member this weave already holds a clone of, declared here with the same url, keeps this weave's clone. The incoming clone must hold nothing this weave's clone lacks, the pinned commit included (`adopt-pool-differs`), and no workweave may link to it (`clone-topology`); it stays where it is, named with the command that removes it once you need nothing in it. No command is printed where this weave's clone borrows objects from it or a link leads to it. Where the link leads to this weave's clone, the two are one, and the clone and the link stay. A path here holding another repository or a directory no project declares is refused (`adopt-pool-occupied`). A member that a project staying in the other weave also lists is refused (`adopt-shared-member`); name both projects in one run. A member the other weave never cloned stays missing, for `rwv update --project <name>`.
- **The project repo moves** to `projects/<name>`, with its branch records, workweave index and state; a name this weave has is refused (`project-dir-occupied`).
- **Workweaves are re-pointed, not moved**: each one the project's index lists keeps its directory, every checkout in it is relinked to the clone that moved, and its marker and its entry in the workweave index now name this weave. An entry that does not verify is refused (`adopt-workweave-unverified`), naming `rwv -C <other weave> doctor --fix`.
- **Roots**: the other weave's root links into the project are removed, and its `.rwv-active` when it names the project. Here the project is activated when no project is active; otherwise only its per-project names are surfaced.

`rwv abort` puts back what the run moved, in the reverse order: this weave's links, the workweaves' pointers, the clones, the project repo, then the other weave's selection and links.

`--json` prints one envelope once the adoption is done, with what its steps print on stderr: the `source` weave, each of the `projects` (`project`, `from`, `to`), each of the `members` with the `clone` this weave now holds (`moved`, `kept` or `shared`) and where the incoming one stood (`from`), the `workweaves` re-pointed, and the project it `activated`, absent where one was active already. See [JSON envelope convention](#--json-envelope-convention).

### `rwv workweave create <name> [--new-branch <W> | --branch <W> | --detach <rev>] [--target <T> | --declared] [--set-branch <m>=<b>]... [--set-new-branch <m>=<b>]... [--pin <m>=<rev>]... [--at <rev>] [--dir <path> | --basedir <path>] [--json]`

`<name>` is spelled bare, or as the `-w` address `<project>--<name>` of the project the verb resolves to; both name the same workweave. Create an isolated workweave for the project the invocation resolves to (see [Project resolution](#project-resolution)); `--project <name>` names another. The workspace the verb runs in is the new workweave's parent and provenance only: it does not switch, and what it holds uncommitted, `rwv.toml` and `rwv.lock` included, stays there as it is, reported. The workweave starts from commits: the parent's checked-out commit, or `--at`, or the tip of the `--target` branch, with each member at the pin of that commit's `rwv.lock`. To fork a workweave from the one you are in, run `rwv workweave create <name>` inside it.

With no branch flag the project repo is on a feature under the minted name `<project>--<name>`, onto the branch the parent has checked out; the minted name is never published. `--new-branch <W>` creates `W` as `rwv branch create` does (bare: a feature onto the parent's branch; `--target <T>`: onto `T`; `--declared`), refusing a name any repo already has (`name` exists). `--branch <W>` opens `W` by its record; a branch with no record needs `--target` or `--declared`, and a spelling that differs from the record is refused (`target` conflict). A branch checked out in another workspace is refused (`checkout`); `--detach <rev>` makes a detached workspace at any revision, such a branch included, and writes no record. Each `--set-branch` and `--set-new-branch` sets a member's declared branch in the new branch's first commit, as `rwv member set-branch` does; every one is judged before anything is written.

Re-running an identical spelling on a clean workweave whose marker matches returns it, reported; any difference is refused (`name` taken) and changes nothing. An empty directory where the workweave goes is taken. With `--dir` naming a workweave whose marker is lost or damaged, or one whose name another directory's marker claims too, the create writes a marker with `<name>`, records the workweave and returns it as it stands; this is the command `rwv doctor` prints for it. It is refused (`target-dir-occupied`) where a member of its `rwv.toml` is missing there.

1. **Manifest worktrees**

1. **Manifest worktrees** — creates a git worktree for every member repo, on the project's branch name for an `owned` or `fork` member of a feature and detached at its pin otherwise (`owned`, `fork`, `dependency`, and `reference`), with `reference` repos' tracked regular files set read-only (`chmod -w`, preserving symlinks).
2. **Project worktree & marker** — creates the project worktree at `projects/<project>/` on the workweave's branch (or detached) and writes `.rwv-workweave` at the workweave root.
3. **Activation** — surfaces workweave-root symlinks, fits host settings such as the cargo `rustc-wrapper` key, runs the integration install hooks (`npm install`, `uv sync`, `cargo fetch`, …) in the new workweave, then verifies the integration files in `projects/<project>/`: a missing or drifted one is reported as a warning naming `rwv doctor --fix`, and `create` authors none. `--no-materialize` skips the hooks; `rwv materialize` inside the workweave runs them later.

On success `create` ends with `workweave <name>: <absolute path>` on stdout (under `--hook-mode` and `--claude-hook`, the path alone). The checkouts with their branches, the record, what stands at the root and the entry in the workweave index are made together or not at all: a create that one member refuses leaves none of them. The files that belong in the checkouts, such as `[workweave]` copies and generated files no commit has, come right after. Where the create is killed, the next `rwv` command that writes ends the first part, and the same `rwv workweave create` line, which that command names, does the rest; a file that stands where a copy goes by then stays, and is named where it differs. rwv commits nothing in the new workweave: a file each workspace makes for itself that is committed stays as its commit has it, and one line names it. A `post-checkout` hook set in a member or in the project repo runs in its new checkout once all of them stand, and before the files that belong there come; what it makes there stays. One that fails leaves the workweave and keeps nothing else from being done: it is named, with the line that runs it again, and `create` exits `3`, or `0` under `--hook-mode` and `--claude-hook`. Where the create is killed before such a hook has ended, the next command names that line too, and nothing runs the hook by itself. An install hook that fails leaves the workweave: the failure is reported as a skipped effect naming `rwv materialize` and `rwv integration set <integration> install false`, and `create` exits 0. A missing tool is a `tool-missing` warning in every mode.

| Flag | Effect |
|---|---|
| `--new-branch <W>` | Create `<W>` for the workweave, as `rwv branch create` does |
| `--branch <W>` | Open `<W>` by its record |
| `--detach <rev>` | A detached workspace at `<rev>`; no record is written |
| `--target <T>`, `--declared` | How a created branch is used, as for `rwv branch create`; refused with `--branch` |
| `--set-branch <m>=<b>`, `--set-new-branch <m>=<b>`, `--pin <m>=<rev>` | As for `rwv branch create`; with `--new-branch` or the minted name only |
| `--at <rev>` | Start the created branch at this revision |
| `--dir <path>` | The exact path to place the workweave at; there is no default (recorded in the index as the absolute path it resolves to). Absolute paths are used as-is; relative paths resolve against the invocation directory. Refused together with `--basedir` |
| `--basedir <path>` | The directory to place the workweave under for this invocation, in place of the recorded default: the workweave lands at `<path>/<project>--<name>`. Relative paths resolve against the invocation directory. Refused together with `--dir` |
| `--project <name>` | Create the workweave for this project instead of the active project (does not change `.rwv-active`) |
| `--no-materialize` | Skip the install hooks in the new workweave; `rwv materialize` inside it runs them later |
| `--json` | In place of the `workweave <name>: <path>` line, one envelope `{ "$schema": "...", "project": ..., "workweave": "<project>--<name>", "name": ..., "path": ..., "branch": ... }`: `path` is the directory to enter, and `branch` the branch its project repo is on (`null` when detached). Refused with `--hook-mode` (`inapplicable-flag`). See `rwv explain workweave` |

Workweaves live at `<basedir>/<project>--<name>/` where `<basedir>` is recorded per-project in the workweave index the project clone keeps (machine-local JSON, in the directory the clone's worktrees share — never in the project's working tree). The default basedir is `<parent-of-primary>/.workweaves`. Set it explicitly with `rwv workweave set-default-create-basedir <path>`; `create` records new entries into the index; every `find`-direction verb (list, delete, sync targets by bare name) resolves via the recorded `name → path` entries with `.rwv-workweave` marker round-trip validation. Each entry also keeps the workspace the workweave was forked from, so a lost or edited marker is restored from the index. Doctor reconciles the index against on-disk state — stale entries are pruned or their marker restored, orphan workweaves are adopted. An index at `projects/<project>/.rwv-workweave-index`, where earlier releases kept it, refuses these verbs as `unmigrated` until `rwv doctor --migrate` writes the index the clone keeps and removes it.

### `rwv workweave set-default-create-basedir <path>`

Record the default basedir for the project: the directory `rwv workweave create` places new workweaves under. Writes the `basedir` of the project's workweave index, in one step, so a kill leaves the old index or the new one. Absolute paths are used as-is; relative paths resolve against the invocation directory. Existing registry entries are preserved. `--dir` and `--basedir` on `create` are unaffected. An explicit, recorded, audit-visible act, not ambient process state. `--project <name>` records it for that project.

### `rwv workweave set-link [<path>...]` and `rwv workweave set-copy [<path>...]`

Write the `[workweave]` `link` or `copy` list of the project's `rwv.toml`: the gitignored paths, relative to the weave root, that `rwv workweave create` links or copies from the workspace a new workweave is made from. The list becomes exactly the paths named, and naming none clears it; a `[workweave]` table left with neither list is removed. Commits only this change, leaving every other edit to `rwv.toml` uncommitted where it is, so a list a hand edit wrote is committed by running the verb with the same paths; a different list typed there and not committed gives way to the one named, which the output says. A project repo on no branch, or on a branch with no record, is committed on as it stands. All of the change is written, or none of it. `--project <name>` writes that project's.

### `rwv workweave set-disposable [<path>...]`

Writes the `[workweave]` `disposable` list of the project's `rwv.toml`: the paths, relative to the weave root, that deleting a workweave removes without asking though rwv did not make them. The list becomes exactly the paths named, and naming none clears it. No setting removes every other entry: that is asked for on each run, with `--discard-unrecognized`. Commits only this change, as `set-link` does. `--project <name>` writes that project's.

### `rwv workweave delete <name> [--discard-uncommitted] [--discard-unlanded] [--discard-unpublished] [--discard-unrecognized] [--delete-remote] [--delete-remote-unlanded <repo>]... [--json]`

`<name>` is spelled bare, or as the `-w` address `<project>--<name>` of the project the verb resolves to, as `create` takes it; another project's address refuses (`unrenderable-name`). `--project <name>` selects the project whose workweave it deletes. Delete a workweave, and apply the deletion rule (see `rwv branch delete`) to its aligned branch when that is a feature.

Everything that would go is judged first: the checkouts, whether the project's manifest names them or not, the repositories nested in them, and whatever else stands at the workweave's root, beside a member or in `projects/`. The delete refuses, having changed nothing, where one of these stands in it:

| What stands there | Token | What lets the delete go on |
|---|---|---|
| An edit in a checkout: a changed or untracked file, one the VCS was told not to look at included (git: marked skip-worktree or assume-unchanged), and a line you wrote in your part of a file rwv shares with you | `edits` `dirty` | commit it, or `--discard-uncommitted` |
| Commits that only a detached HEAD holds | `alignment` `detached with unpushed commits` | put them on a branch, or `--discard-unlanded` |
| A checkout stopped mid-operation (a rebase, merge, cherry-pick or bisect), or an operation the workspace records | `edits` `mid-operation` | the operation's own continue, or `rwv abort`; an operation whose project checkout directory is gone is ended by this delete, since abort cannot restore it and lets go of the claim a stopped `rwv land` held on its target |
| A checkout somebody locked, its folder there or gone | `locked-checkout` | the line printed, which unlocks it |
| One checkout's folder is gone, and its clone has something for it | `workweave-drift` | one line printed brings the folder back, another says it is meant to be gone and keeps what the clone's record holds as a restore point |
| A repository nested in a checkout, or in an entry at the workweave's root, that holds what no remote is confirmed to have, or whose remote does not answer | `dropped-repo-has-unique-commits`, `remotes-unconfirmed` | publish it, move the repository out, or `--discard-unpublished` |
| A full clone, a checkout linked to a clone that is not the weave's, or a link, standing in a checkout's place, whatever is in it | `standalone-in-workweave` | move it out of the workweave, then the line printed, which ends the delete; no flag lets it go |
| An entry nothing declares disposable, a full clone no `rwv.toml` names included | `unrecognized-root-entries` | move it out, `rwv workweave set-disposable <path>...`, or `--discard-unrecognized` |
| A folder you cannot list, or another user's that you cannot empty | `unremovable-entries` | the `chmod` line printed; for another user's, remove it or give it to you |
| Something that does not read | `unreadable-status` | mend it or move it out; no flag lets it go |

It also refuses, restoring nothing, when the workweave's marker, the project clone's index and its project checkout's link to that clone disagree: the refusal names `rwv doctor --fix`, which restores the marker or the entry. Each line a refusal prints repeats the discard flags the delete was given.

What goes without being asked about, since nothing a person made is lost: a file rwv or an enabled integration generated (where it differs from its commit, as a `Cargo.lock` a build changed does, it is kept as a restore point that `rwv restore-point prune` clears away), the files a branch moved from elsewhere left behind, and a link at the root, named with where it led; what it leads to stays.

What goes and is kept nowhere is named in the output: how many ignored files went with each checkout and the first few of them, each repository that went, the hooks and settings a clone was set up with, and what git was told for one checkout alone (git: `git config --worktree`).

A branch is no refusal: the workweave is removed, the rule keeps a branch that has not landed, that other branches' records land into, or that another workspace has checked out, and the exit status is `3`. The output lists each survivor with its reason, and `--json` carries them in `survivors`.

The whole workweave goes in one step, with the branches that landed and its entry in the list of workweaves, or nothing goes; a workweave made from it gets its parent in the same step. One that is killed is ended by the next `rwv` command that writes there. What somebody saves in it while the delete runs is not lost: saved before anything went, it is judged like everything else, and with `--discard-unpublished` or `--discard-unrecognized`, which discard for good, the delete stops instead and prints the line again. Saved later, the checkout or the folder it is in stays where it is and is named, and the exit status is `3`; the folder is no workweave any more then, and what is in it is yours.

`--discard-uncommitted` and `--discard-unlanded` do not discard for good: each keeps what it consents to losing as a [restore point](#rwv-restore-point) before anything is removed, and a restore point that cannot be written stops the delete with nothing changed. `--discard-uncommitted` keeps each checkout's uncommitted edits as a commit on its HEAD (untracked files included, ignored ones not); it takes nothing a repository nested in the checkout holds. `--discard-unlanded` keeps the commits a detached HEAD holds that no branch reaches and the tip of each branch of the workweave it deletes, one that has not landed included. The report lists what was discarded by kind (edits, detached commits, unlanded branches), the first two each with the command that brings it back; `rwv restore-point list` shows the restore points afterwards.

A workweave whose recorded directory is gone is deleted the same way: the deletion rule judges the branch its project checkout's registration has checked out, what only a registration still holds (a commit on no branch, files recorded for the next commit) is kept as a restore point and named, the submodule stores each keeps are asked, and the registrations and the entry are dropped. A verb addressed at it with `-w` refuses (`stale-registry-entry`), naming `rwv doctor --fix` run inside it where it moved and `rwv workweave delete <name>` where it is gone.

**Repositories inside.** A repository nested in a checkout goes with the checkout, whether a submodule's or one somebody cloned or made there, in an ignored directory too, and nothing else holds what is committed, set aside or edited there. So does one in an entry at the workweave's root, one declared disposable included. It does not look at files kept beside the commits, such as the ones Git LFS keeps in `.git/lfs`: publish those first (git: `git lfs push --all <remote>`). The refusal has a line for each: the branches, tags, edits set aside and commits no remote has, and how many edited and untracked files, the first few by name.

- A commit counts where no branch of its remotes reaches it and no ref of theirs, a tag included, names it, as they answer now. Asking moves no ref of the repository. The remotes of all that goes with the workweave have 20 seconds together, and nobody is prompted for a password. One that has not answered by then refuses (`remotes-unconfirmed`).
- A tag with a message of its own (git: an annotated tag) counts like a commit: its message is a text somebody wrote. It counts where neither a remote nor the store the repository was made from has that very tag, even where the commit it is on is kept. A tag that is only a name goes with its repository, and the delete names it where neither has a tag of that name on the same commit.
- A repository that only ever fetched is not asked about: no ref but branches, remote-tracking branches and tags that are only a name, each reached by its remote-tracking branches as last fetched, none of these written by a push, and a record of where its checkout stood that starts with a clone from a server and names only clones, checkouts and resets to fetched commits. Such a clone or submodule goes with the network down.
- What the store a repository was made from keeps by a branch, a tag or a remote-tracking branch as last fetched is not asked about, where that store stays: for a submodule of a member, the member's clone's own copy of it; for another repository, the directory of this machine its record names as what it was cloned from. An untouched submodule of a workweave goes with the network down too.
- Where a repository's record does not say that it was cloned from a server, its remote-tracking branches count like its own: they may be the branches of a store on this machine, which no server ever had. A record can be missing, or empty once git has expired it, as it does after 90 days. A submodule rwv made for a workweave counts as cloned from a server, but for a remote whose URL was changed since.
- The remote-tracking branches of a remote that is a directory of this machine count like the repository's own, whatever the record says. In a clone from a server, one whose URL was changed by hand from a directory to a server counts as a server's: git keeps no trace of the change.
- A remote-tracking branch whose commit a push put there counts like the repository's own, so its remote is asked. Where git keeps no record of the push, or has expired it after 90 days, the branch counts as fetched.
- A commit that only the log of where the repository's checkout stood still names, as after an amend or a move away from a commit on no branch, holds nothing. The delete names it.
- A remote that is pushed to by another URL than it is fetched from, or by a second one, is asked as well: a push marks as the remote's what the place it is fetched from may never have had.
- A remote that is a directory of this machine, by a path or a `file://` URL, and by the URL the repository's configuration makes of the one recorded, is always looked at. Where no repository stands there now, or it cannot be read, or its repository or one it borrows commits from goes with the workweave, it counts as no remote, and the refusal says which. A folder that is missing may be on a disk that is not mounted: mount it or bring it back, and the same line looks again. A bundle file is not looked into and counts as none, and so does a partial clone, which lacks files of its commits. One with a cut history holds the commits it has and none before.
- What no remote of a repository has is looked for among what the remotes of the others that go with it answer. So a clone of a mirror goes with that mirror, where all it has is on the mirror's own remote. Of two clones that have only each other, both count.
- An edit or untracked file counts wherever the repository's own status shows it, or would if the VCS had not been told not to look at it. Files it ignores do not hold it.
- A linked worktree of a repository that stays counts by its edits, and by the commits of a detached HEAD that no ref reaches.

`--discard-unpublished` lets all of that go for every nested repository at once, edits included, for good: no restore point is kept, since it would go with the repository. No remote is asked then, so what each is told to have is as last fetched. An operation stopped in one (`edits` `mid-operation`) refuses whatever the flags, and so does one that cannot be read.

**Entries at the root.** Disposable by declaration alone: rwv's own files, the paths an enabled integration generates at the root (cargo's `target`, `node_modules`, `.venv`), the links the `[workweave]` `link` entries made, `copy` entries that are still as they were copied, or what their source holds now, and the `disposable` list. A directory that holds no file goes too, and the `.DS_Store` file that macOS writes in a folder its Finder shows. `--discard-unrecognized` removes the rest, the repositories in them included, with no restore point; the refusal names what only those hold.

`rwv land --retire` judges the same, with no discard flag: see `--retire` of `rwv land`.

`--delete-remote` also deletes each push branch of what belongs that has landed on the target's remote-tracking branch, and `--delete-remote-unlanded <repo>`, needing `--discard-unlanded`, also deletes the named repo's push branch whether or not it landed, after keeping its tip as a restore point. A push branch of a repo no flag names that has not landed is kept.

`--json` emits the envelope `{"$schema": "...", "project": "...", "discarded": {"edits": [...], "detached_commits": [...], "unlanded_branches": [...], "gone": [...]}, "left": [...], "deleted": [...], "survivors": [...], "records_dropped": [...]}`; `left` has a line for each thing that came or changed while the delete ran and stays, and the last three are the deletion rule's, as `rwv branch delete` emits them, and are empty when the workweave's aligned branch is not a feature.

### `rwv workweave list [--json]`

List workweaves for a project, one per line: the name, a tab, and the absolute path of the directory it is in. `--project <name>` names the project. `--json` emits `{"$schema": "...", "project": "...", "workweaves": [{"name": "...", "path": "...", "branch": "..."}]}`; `branch` is the branch the workweave's project repo is on, and null when that repo is detached or cannot be read.

### `rwv workweave [--hook-mode] [--claude-hook]`

Two flags on `workweave` itself, preceding the subcommand, for driving workweave creation and teardown from Claude Code's own hook events instead of the shell.

| Flag | Effect |
|---|---|
| `--hook-mode` | With `create`, print only the new workweave's path to stdout instead of the usual create output; everything else, install-tool output included, goes to stderr. An install hook or a `post-checkout` hook that fails in the created workweave is a warning, and `create` exits 0 |
| `--claude-hook` | Read a Claude Code hook payload as JSON from stdin and dispatch on it directly, bypassing the subcommands entirely. `hook_event_name: "WorktreeCreate"` runs a bare `create` — project inferred from the hook's `cwd` (the current workweave's project, or the primary weave's active project), name derived from `branch_name` (falling back to a timestamp) — and prints its path to stdout; an install hook or a `post-checkout` hook that fails there is a warning, as under `--hook-mode`. `"WorktreeRemove"` deletes the workweave named by `worktree_path`; fire-and-forget, warnings go to stderr and it always exits `0`. Conflicts with `--hook-mode` |

`rwv setup claude` registers `rwv workweave --claude-hook` for both the `WorktreeCreate` and `WorktreeRemove` Claude Code hook events; `--hook-mode` is for a hook command you write yourself.

### `rwv status [--json] [...]`

Show per-repo state for the CWD workspace: each repo's branch, tip and lock relation, and below the table what stands apart on the axes `status` reads. Where an `owned` or `fork` member of a checked-out feature holds commits beyond its pin (`pin` `ahead` or `unpinned`), a line reading `rwv land records these pins:` lists the members: the landing records them itself, so no `rwv lock --commit` is needed first.

| Flag | Effect |
|---|---|
| `--json` | Output as JSON (see envelope below) |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |
| `--role` / `--repo` | [Selector filters](#selector-grammar); narrow the table and the `--json` `repos` array. A filter matching no repo is refused ([`selector-matched-nothing`](./refusals.md#selector-matched-nothing)), as `lock`, `fetch`, `pull`, `push` and `update` refuse it |

| Column | Values |
|---|---|
| path | Repo path relative to weave root |
| branch | Current branch name, `-` if detached |
| tip | Current HEAD SHA (first 12 chars) |
| lock SHA | SHA from `rwv.lock` (first 12 chars), `-` if no lock |
| relation | `ok` / `ahead` / `behind` / `diverged` / `no-lock` / `unknown` / `missing` / `unreachable` / `no-working-copy` |
| mid-op | `mid-rebase` / `mid-merge` / `mid-cherry-pick` / `mid-revert` / `mid-bisect` when the repo is stopped in that operation; absent otherwise |
| edits | `[edits: <n> changed, <n> marked for commit, <n> unresolved, <n> untracked]`, each part only when nonzero: the checkout's uncommitted files, ignored files not counted; absent for a clean checkout. `--json` carries the counts as `edits` on every repo. `rwv doctor`'s `working-tree-drift` judges whether such edits stand in the way of the lock |

Status exits `3` when part of what it reports could not be read: a project whose `rwv.toml` or `rwv.lock` did not load, a read it names with `rwv status: ... could not ...` (each one in the `--json` `unread` array, with its `subject`, `reading` and `error`), a workspace state or an operation record that does not read. It still prints everything it could read. It exits `0` when every read succeeded, whatever state the repos are in.

`--json` emits the envelope `{"$schema": "...", "repos": [...]}`. See [JSON envelope convention](#--json-envelope-convention).

Below the table, `status` prints:

- the branch each project's workspace last aligned its members for (`<project> aligned for <branch>`, `aligned detached`, or `aligned for no branch`);
- one `alignment` line for each member that is not in its expected state, with the commits that a move off its branch would leave, and one for a member carrying the fact `checkout` (its branch is checked out in another workspace, so it sits detached at its pin); for the project repo, `project moved`, `project unaligned` or `project detached` against the aligned branch;
- `target` `record changed` for the project repo's checked-out branch when its record changed since this workspace last saw it, and not by this workspace (see `rwv branch set-mode`);
- one `pin` line for each member whose HEAD is not at the commit the lock pins for it: `none` (the lock has no entry), `unreachable`, `behind`, `diverged`, `unpinned` (commits beyond the pin that nothing else holds, listed) or `ahead` (commits beyond it that are pushed or pinned by another project's live lock, with the fact `pinned-by`);
- one `push-branch` line for each member whose checked-out branch needs attention: `behind` (take it in with `rwv update --remote --repo <m>`), `diverged`, `gone`, `foreign upstream` and `no push target`. A branch that is `ahead` of its push branch is the ordinary state of work in progress and has no line. A `gone` line appears only while the branch holds commits no remote-tracking branch reaches, and lists them: a branch whose upstream was deleted after its work landed is not marked;
- one `operator branch` line for each local branch of a member that holds unpushed commits nothing else accounts for: it is checked out nowhere, is named after no recorded weave branch of any project here, and is no declared branch of that member. The line gives the member, the branch and its count of unpushed commits, and notes a gone upstream; it prints no choice, because such a branch is legal;
- the restore points each repo holds (`restore point <repo> <name> <tip>`), the listing `rwv restore-point list` gives.

The lines about a member follow the selector. The lines about the project (`aligned for`, `project moved`, `project unaligned`, `project detached`, `record changed`) print only when no `--role` or `--repo` is given. It reads refs as last fetched, so `rwv fetch` first. `--json` carries the same as `aligned`, `judged` (each line with its `axis`, `state`, `facts` and `choices`; empty when none stands apart), `operator_branches` (with the unpushed `commits`) and `restore_points`.

A `missing` relation names a clone directory that has vanished; the repair is [`rwv update`](#rwv-update-), which clones the member again, run from the weave root (see `rwv doctor` for the paired detection: `missing-canonical-clone`, `dangling-reference`). An `unreachable` relation names a clone that is present but whose object store lacks the locked SHA; `rwv update` does not repair it (with the directory present it performs a local checkout without a network fetch). If the remote still has the revision, [`rwv fetch`](#rwv-fetch-) or the VCS's fetch (for git, `git fetch`) in the affected repo re-pulls it; if the remote's history was rewritten, re-lock to a reachable state — see [reconcile repos](../how-to/reconcile-repos.md).

A `no-working-copy` relation names a clone that holds a working copy while its repository is recorded as having none; the lock is not at fault. `rwv doctor --fix` repairs it, as the [`marked-bare`](./doctor-findings.md#marked-bare) finding says.

### `rwv log [<range>] [--against <W>] [--diff] [--json] [--project <name>]`

Show the VCS's log in each repo of the project the invocation resolves to: every member, then the project repo (`projects/<project>`). It runs in a primary weave or a workweave alike; `rwv -w <project>--<name> log ...` addresses a workweave from elsewhere. Nothing is written.

| Flag | Effect |
|---|---|
| `<range>` | A range in the VCS's own syntax (for git, `main..feat-x`, `feat-x..`, `v1.2...main`), read in every repo. Each endpoint resolves in each repo as the VCS would resolve it. Refused together with `--against` |
| `--against <W>` | A weave branch's pins have their own spelling. Per member, list the commits HEAD reaches that `<W>`'s pin for that member does not; in the project repo, those `<W>` lacks. `<W>` is a branch of the project repo, local or remote-tracking as last fetched, whose tip carries `rwv.toml`. A member `<W>` does not pin is listed as `not in <W>`. Run it in a feature to list what the feature has not landed on its target |
| `--diff` | With `--against` only: show each repo's diff from the common ancestor of its pin and HEAD to HEAD, in place of the commit listing. Anchored at the common ancestor, so commits the pin gained after HEAD forked are not shown as reversals |
| `--json` | Emit the envelope below |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

With neither `<range>` nor `--against`, each repo lists the VCS's log of its HEAD; there is no default weave branch, so a bare `rwv log` never reads pins.

A repo where a `<range>` endpoint names nothing prints `name no-such-branch` naming the endpoint in its own section, the other repos are still listed, and the exit is non-zero; the refusal that follows on stderr prints the choices and the `rwv explain name` route. An `--against` whose `<W>` is no weave branch refuses `name no-such-branch` before listing anything. A repo that could not be read in full for another reason (a missing checkout, a pin the checkout does not hold) is listed with a `note` and leaves the exit at `0`.

Text output is one `=== <path> ===` section per member followed by `=== (project) ===`, each listing `<12-character sha> <subject>`. `--json` emits `{"$schema": "...", "range"?, "against"?, "diff", "repos": [...]}`. Each element of `repos` carries `path`, `head`, and `commits[]` (each `{ "sha", "short", "subject" }`); with `--against`, `pin` (the commit `<W>` pins for the repo, `<W>`'s own tip for the project repo, absent for a member it does not pin); with a range, `endpoints[]` (each `{ "spelled", "id" }`, the commit each endpoint names in that repo); under `--diff`, `diff_base` and `diff`; `note` when the repo could not be fully read; and `refused[]` (the records [below](#refused-repos-under---json)) in a repo where an endpoint named nothing. See [JSON envelope convention](#--json-envelope-convention).

### `rwv branch`

Create a weave branch, record how one is used or how it accepts landings, list the weave branches with their records, rename one, or delete one. A weave branch is a branch of the project repo that carries `rwv.toml` and `rwv.lock`. Its **record** is `feature` (work onto a target branch, with `as` the target's own mode when the record was written) or `declared` (members on the branches its `rwv.toml` entries declare). Records are kept on a branch of the project repo of their own, written without a checkout, and every verb that aligns members, locks, lands or publishes (`update`, `pull`, `update --remote`, `lock`, `sync`, `land`, `push`) refuses a checked-out branch that has none, naming `rwv fetch` and `rwv branch set-mode`. `rwv init`, `rwv clone` and `rwv workweave create` record the branch they leave checked out. See [Formats](./formats.md#branch-records).

### `rwv branch create <W> [--target <T> | --declared] [--set-branch <m>=<b>]... [--set-new-branch <m>=<b>]... [--pin <m>=<rev>]... [--at <rev>] [--json] [--project <name>]`

Create `<W>`, write its record, and switch the workspace to it, as the VCS's own branch creation switches: uncommitted edits are carried, an uncommitted `rwv.toml` included. A bare create is a `feature` onto the checked-out branch, which must have a record that reads (`target` `unrecorded` otherwise), starting at that branch's tip as `--target` does; a feature's `owned` and `fork` members get branches `<W>` at their pins. A `declared` branch's members keep following the branches its entries declare. Every repo is judged first and nothing is written while any is refused. The record, the project's branch and the members' then come together, all or none; if it's killed in the middle, the next `rwv` command that writes there finishes it or takes it back, and says so. A changed generated file that `<W>` has otherwise is kept in a restore point, which the output names.

| Flag | Effect |
|---|---|
| `--target <T>` | A `feature` onto `<T>`, which must have a record that reads. Starts at `<T>`'s tip: the newer of `<T>` and its upstream as last fetched |
| `--declared` | A `declared` branch, starting at the checked-out commit |
| `--set-branch <m>=<b>` | Declare the existing branch `<b>` for member `<m>`, in `<W>`'s first commit, as `rwv member set-branch` does; repeat per member |
| `--set-new-branch <m>=<b>` | Create `<b>` and declare it for member `<m>`, in `<W>`'s first commit, as `rwv member set-branch --new` does; repeat per member |
| `--pin <m>=<rev>` | Start `<m>`'s branch at `<rev>`, as `rwv member set-branch --at` does; needs a `--set-branch` or `--set-new-branch` naming `<m>`, and may be given once per member |
| `--at <rev>` | Start at this revision. An uncommitted `rwv.lock` is carried only where the branch starts at the checked-out commit; elsewhere it is refused (`edits`) |
| `--project <name>` | Operate on this project instead of the active project |

From a detached project repo a spelling is required and `<W>` starts at its HEAD. A create that starts at `<T>`'s tip is refused while `<T>` and its upstream have diverged (`push-branch` `diverged`), naming `--at <T>`. Refused with nothing created: a name any repo has, locally or on a remote as last fetched (`name` `exists`); the records branch's name or one below it (`name` `reserved`); a feature name a live weave branch declares for a member (`name` `declared`) or another project's feature uses for a member both list (`name` `feature`); an operation in progress in a repo it would move (`edits`). See [`rwv explain branch`](./explain/branch.md).

`--json` emits the envelope `{"$schema": "...", "branch": "...", "record": {...}, "at": "..."}`: the record written (`mode`, and for a feature `target_branch` and `as`) and the commit the branch starts at. See [JSON envelope convention](#--json-envelope-convention).

### `rwv branch set-mode [<W>] <feature|declared> [--target <T>] [--json] [--project <name>]`

Write the record of `<W>`, the project repo's checked-out branch when none is named. Where this workspace has `<W>` checked out, its members go where the new record has them, as `rwv update` aligns them, together with the record: if it's killed in the middle, the next `rwv` command that writes there finishes it or takes it back, and says so. A member that can't go, for an edit or a commit of its own, stays where it is and is named; the record is written, the exit status is `3`, and `rwv update` puts the member there once that is out of the way. Another workspace on `<W>` is not touched. `<W>` must exist locally or on a remote as last fetched (`name` `no-such-branch` otherwise). The mode is always the last word, so a branch named `declared` is still a branch when two words are given.

| Mode | Takes |
|---|---|
| `feature` | `--target <T>`, required: the branch the feature lands into, which must have a record that reads as one value. Its mode is stored as `as`. A `--target` whose chain of targets returns to `<W>`, `<W>` itself included, is refused (`target` `cycle`) |
| `declared` | no `--target` |

A `--target` with no record is refused as `target` `unrecorded`, naming `rwv branch set-mode <T>`. Declaring `<W>` is refused as `target` `dependents` where a branch landing into `<W>` holds commits of `<W>` that `<W>`'s own target lacks: a declared branch is no target a retarget of that branch is judged against. Where `<W>` lands into a feature and the change records it as landing into another branch or as declared, it is refused as `target` `holds unlanded work` while `<W>`'s project branch holds commits of that feature that neither the feature's own target nor the new target holds: the feature has not landed them, its landing rebases them, and a record moves no commit, so `<W>` would be left on the old copies. The refusal offers landing `<W>` first, and retiring it once it has landed; once the feature has landed them, the change runs. The run prints `<W>: <was> -> <now>` when it replaces a differing record, `<W> is <record>` when there was none, and `<W> is already <record>; nothing to change` for an identical one, which writes and commits nothing and re-aligns no member. Recording a feature prints where it lands (`target-recorded`), `<W> lands into <T>`, and, where `<T>` is declared, the members whose entry in `<W>` differs from `<T>`'s. Where `<T>` is a feature recording no top-level `history`, a further line says so and names the root of its chain and what that records: a landing or sync that needs more than a fast-forward refuses until `--history <h>` is given for the run. A change to `<W>`'s mode lists each feature that targets `<W>` and recorded its mode differently, which refuses to land until rebound. A branch whose entry two writers set differently (`target` `conflict`) or whose entry does not read (`target` `unreadable`) is settled by this verb, which writes the one value. The records branch's own name and every name below it is refused as `name` `reserved`. Recording a feature is refused where an `owned` or `fork` member's branch of its name is one a live weave branch declares (`name` `declared`) or one another project's feature of that name uses for a member both list (`name` `feature`).

Each workspace keeps the record it last saw for each branch. When the checked-out branch's record differs from it and this workspace did not write the change, because it arrived by fetch or another workspace of this clone wrote it, `status`, `update`, `pull`, `switch`, `push` and `land` report it as `target` `record changed`, with the old and the new value and where it came from, and `rwv sync` refuses on it before anything moves. `rwv update` accepts the change, storing the new record: it prints the change once, without choices, and a line saying it accepted it; `rwv branch set-mode <W> feature --target <T>`, or `declared`, restores the old value, and is offered only where the old target still has a record: after `rwv land --retire` removes it, `rwv update` is the one choice. A record this workspace writes (`branch set-mode`, `branch create`, `branch rename`, `workweave create`) is stored as it is written and never reported to it, and a workspace that has stored no record for the branch stores the one it reads without a report.

`--json` emits the envelope `{"$schema": "...", "branch": "...", "was": {...}, "record": {...}}`: `was` the record the branch held before (`null` for none), `record` the one it holds now. See [JSON envelope convention](#--json-envelope-convention).

### `rwv branch set-history <linear|merge|ff-only|--unset> [--repo <path>] [--json] [--project <name>]`

Record how the checked-out weave branch accepts landings: its top-level `history`, or with `--repo` one member's, which overrides the top-level one for that member. `--unset` removes the key; a member whose own key is removed follows the top-level one again. No value is the default and no role implies one, so a project whose `rwv.toml` names none has the setting unset, and no verb writes one but this. A value the file already holds is not rewritten, and is committed when the commit lacks it, so a hand edit is finished by running this.

| Value | Taking the target's work in | Landing |
|---|---|---|
| `linear` | fast-forward, else rebase onto it | fast-forward, else rebase onto the target, then fast-forward |
| `merge` | fast-forward, else a merge commit | fast-forward, else a merge commit |
| `ff-only` | as `linear` | fast-forward only |

| Flag | Effect |
|---|---|
| `--unset` | Remove the setting instead of writing one |
| `--repo <path>` | The member whose own setting to write; `projects/<name>`, this project's repo, names the top-level setting, as no `--repo` does. Another project's repo, and a member the manifest does not list, are refused |
| `--project <name>` | Operate on this project instead of the active project |

The change is committed alone, as `member set-role`'s is: any other uncommitted edit to `rwv.toml` stays uncommitted, and so do uncommitted changes to other tracked files of the project repo, named in one line. Refused before anything is written: an operation in progress. A project repo on no branch, or on a branch with no record, is committed on as it stands, and the output says that no branch leads to that commit. A different value typed into `rwv.toml` and not committed gives way to the one named, and the output says so. All of the change is written, or none of it. A value other than the three is refused by the argument parser, and in a hand-edited `rwv.toml` by every verb that reads the file. A `history` one project's live weave branches record for a member another project records differently is reported by `rwv doctor` as [`history-disagreement`](./doctor-findings.md#history-disagreement).

`--json` emits the envelope `{"$schema": "...", "key": "...", "was": ..., "history": ..., "committed": ...}`: `key` is `projects/<name>` for the top-level setting or the member's path, and `was` and `history` are `null` for no setting. See [JSON envelope convention](#--json-envelope-convention).

### `rwv branch list [--json] [--project <name>]`

List each weave branch, local or only on a remote as last fetched, with its record: `declared`, `feature onto <T>, a <mode> branch`, `unrecorded`, `conflict`, `unreadable` or `cycle`. `*` marks the checked-out branch; `[unpublished]` marks an entry no remote's records, as last fetched, hold; `[target gone]` a target that exists nowhere; `[remote only]` a branch with no local copy. It reads refs as last fetched and writes nothing: the records of the remotes are merged in memory, not into the local records branch.

`--json` emits the envelope `{"$schema": "...", "branches": [...]}`. Each branch has `name`, `checked_out`, `local`, `record` (an object whose `state` is `declared`, `feature` with `target_branch` and `as`, `unrecorded`, `conflict` with `values`, `unreadable` with `reason`, or `cycle` with `chain`), `published` (absent for an unrecorded branch) and `target_gone`. See [JSON envelope convention](#--json-envelope-convention).

### `rwv branch rename <new> [--adopt] [--json] [--project <name>]`

Rename the project repo's checked-out branch to `<new>`. A declared-mode project branch is renamed like any other: protection bars only its rewrites. In a feature, the same-named branch of each `owned` and `fork` member that has one is renamed too, except one a live weave branch declares: that branch is not the feature's and stays where it stands, and the member's branch `<new>` starts at its tip, the member's checkout here moving onto it (reported as `branched <repo>: <new> starts at <old>`, naming the declaring branches). A declared-mode branch's members sit on the branches `rwv.toml` declares and are not touched. Each renamed branch stops taking in from the remote branch it did, and each old remote branch is reported on stderr as `left: <repo> <old>: <remote> still has it`, with the `rwv branch delete <old> --target <new> --delete-remote` that deletes it once landed. The record, its stored entries, every record that lands into `<old>` (retargeted to `<new>`, and published with a push of that branch) and the workspace's aligned branch move with it in one commit; nothing is left under the old name. A run that stopped partway is completed by running it again.

| Flag | Effect |
|---|---|
| `--adopt` | Take up a branch a remote already has under `<new>`, a rename made on the forge or on another machine: each renamed branch whose push target has `<new>` takes in from it, and the project branch must have one. Refused where the two have diverged (`push-branch` `diverged`, the unpushed commits listed) |
| `--project <name>` | Operate on this project instead of the active project |

Refused, before anything changes: a branch with no record that reads (`target` `unrecorded`, `conflict`, `unreadable`); a `<new>` that exists as a local branch of any repo the rename moves, or on a remote as last fetched without `--adopt` (`name` `exists`), or that holds a record of a value other than the one moved (`name` `exists` without `--adopt`; with it, `target` `differs` listing both values); a feature `<new>` that a live weave branch declares for a member (`name` `declared`) or that another project's feature uses for a member both list (`name` `feature`); the records branch's name or a name below it (`name` `reserved`); a branch checked out in another workspace (`checkout`); a record that lands into `<old>` and does not read (`target`); a detached project repo. See [`rwv explain branch`](./explain/branch.md).

`--json` emits the envelope `{"$schema": "...", "from": "...", "to": "...", "record": {...}, "retargeted": [...], "left": [...]}`: the record moved, the branches now landing into the new name, and each `path` and `remote` still holding the old name. See [JSON envelope convention](#--json-envelope-convention).

### `rwv branch delete <W> [--target <T>] [--discard-unlanded] [--delete-remote] [--delete-remote-unlanded <repo>]... [--json] [--project <name>]`

Delete `<W>` and the branches that belong to it, by the deletion rule: the project branch `<W>` (which may exist only on a remote, as last fetched) and, in each member `<W>`'s `rwv.toml` lists, the branch of the same name that no live weave branch declares. A declared branch never belongs. A branch that belongs is deleted when everything on it has landed on the branch `<W>` lands into, no live lock pins a commit that only it reaches, and, for the project branch, its published copy has landed or holds no change the branch `<W>` lands into does not carry, and no member branch that belongs survives. Members are judged first. A branch the rule keeps survives with its record and is reported with its reason (`unlanded`, `pinned`, `open-head`, `members`, `dependents`, `checked-out`, `unread`, `unconfirmed`); the exit status is then `3`. A `<W>` that no repo has a branch of loses its record.

| Flag | Effect |
|---|---|
| `--target <T>` | The branch whose commits count as landed; the record's target when omitted, and required for a branch that is not a feature (`target` `no target`). `<T>` needs a record that reads |
| `--discard-unlanded` | Also delete a branch that has not landed, after keeping its tip as a restore point. Lifts the landed clause only: a pinned branch survives |
| `--delete-remote` | Also delete each push branch of what belongs that has landed on the target's remote-tracking branch: its upstream, never another remote's branch of that name |
| `--delete-remote-unlanded <repo>` | Also delete that repo's push branch, landed or not, an open pull request's head included, after keeping its tip as a restore point, and kept (`pinned`) while a published lock pins a commit no other remote-tracking branch reaches. One repo per occurrence, as `rwv restore-point drop` names it; needs `--discard-unlanded`; never the push branch of a declared-mode project branch (`protected` `declared mode`): a declared line that is being given up unlanded is recorded as a feature first (`rwv branch set-mode <W> feature --target <T>`), which makes it an ordinary branch, and `rwv branch delete <W> --discard-unlanded --delete-remote-unlanded projects/<name>` then applies; the refusal, and the `open-head` survivor a plain delete leaves, print both lines |
| `--json` | Emit one envelope with `branch`, `target`, `deleted`, `survivors` and `records_dropped` |
| `--project <name>` | Operate on this project instead of the active project |

A `<W>` another checkout is on, and one other branches' records land into, stays (`checked-out`, `dependents`), named with who holds it. What has landed here as last fetched is deleted offline too; else the remotes the branches have an upstream or a push branch on are asked where they have it, and one that does not answer is named beside what stays. A branch is never landed on a branch of its own name.

What goes here goes in one step in all repos, with its settings and its record, or nothing goes. Then the push branches go at their remotes, each only from the tip it was judged at, the project's last and only once every member's has gone. One whose remote does not take the delete, or that somebody pushed to meanwhile, stays there (`unconfirmed`, `site` `remote <name>`, the answer listed), and the record stays; the line printed deletes it later, judged by what the remote has by then. The record goes with the branch unless something of it stays, a remote still has a copy or a workspace of this machine is aligned for it; [`rwv doctor --fix`](doctor-findings.md#stale-branch-record) drops the records of other branches that exist nowhere.

`--json` emits the envelope `{"$schema": "...", "branch": "...", "landed_on": "...", "deleted": [...], "survivors": [...], "records_dropped": [...]}`; `landed_on` is absent where only a record went. Each `deleted` record has `path`, `branch`, `site` (`local` or `remote <name>`), `because` and `restore_point` when one was kept first; each survivor has `path`, `branch`, `site`, `reason` and `detail`. See [JSON envelope convention](#--json-envelope-convention).

### `rwv switch <W> [--project <name>]`

### `rwv switch --detach <rev> [--project <name>]`

Put the project repo on `<W>` and align the members to it, or detach the workspace at `<rev>`; the project repo and the members move together or not at all. A recorded branch reopens bare. An unrecorded branch is refused (`target` `unrecorded`, naming `rwv fetch` and `rwv branch set-mode`): record it, then open it. `<W>` may exist only on a remote as last fetched. Opening a feature is refused where an `owned` or `fork` member's branch of its name is one a live weave branch declares (`name` `declared`) or another project's feature of that name uses (`name` `feature`); a collision that arrives after the feature was opened refuses the verbs that align or publish it the same way, naming `rwv branch rename` and `rwv branch set-mode <W> declared`. `rwv switch` with no branch is refused: aligning members for the checked-out branch is `rwv update`.

| Flag | Effect |
|---|---|
| `--detach <rev>` | Detach the project repo at `<rev>` and every member at the pin the lock holds there; no record is written |
| `--project <name>` | Operate on this project instead of the active project |

The project repo moves as the VCS moves it, carrying edits the move does not overwrite. Every repo it would move is judged before anything moves: refused are a branch checked out in another workspace (`checkout`), an operation in progress or edits the move would overwrite (`edits`), an uncommitted `rwv.toml` or `rwv.lock` (`edits`, naming `rwv lock --commit`), and a member that cannot move (`alignment`). From a detached project repo, what its HEAD holds that no branch reaches is kept as a restore point first. A branch whose `rwv.toml` an earlier release wrote is switched onto and the run stops before the members, refused as `unmigrated` `member-keys`, naming `rwv doctor --migrate`. See [`rwv explain switch`](./explain/switch.md).

### `rwv pull [...]`

Fetch, fast-forward the project branch to its upstream, then update the members to the lock it holds. Three steps, in order:

1. The pruning fetch of every repo, as [`rwv fetch`](#rwv-fetch-). A repo it could not complete refuses the pull before anything is taken in.
2. The project branch fast-forwards when it is behind its upstream, and reports what the commits it took in changed: `re-pinned` for a member whose pin the pulled lock moved to a commit that does not descend from the old one, and `member-changed` for each member entry the pulled `rwv.toml` added, removed or changed. The primary's clone of a member it removed stays where it is, named with what it holds that is nowhere else and the command that deletes it. A branch that is at its upstream, ahead of it, or has none has nothing to take in. One that has diverged refuses as `push-branch` `diverged`, with nothing changed, unless `--merge-upstream` merges it or `--reset-to-upstream projects/<name>` moves it to its upstream. Before the branch moves, an uncommitted change to a file the fast-forward would overwrite refuses as `edits` `dirty`, listing the files, and an uncommitted `rwv.toml` or `rwv.lock` refuses as `edits` `rwv.toml or rwv.lock uncommitted`; other uncommitted changes stay as they are, named in one line.
3. [`rwv update`](#rwv-update-), which `--role` and `--repo` narrow.

| Flag | Effect |
|---|---|
| `--role` / `--repo` | Selector filters; they narrow step 3 only |
| `--merge-upstream` | Merge a diverged project branch with its upstream, first parent the upstream. Each member whose pin both sides changed under one declared branch first merges the other side's pin into its branch (a branch no checkout has attached merges as refs); the merged `rwv.toml` decides the member set, a member it drops is pruned once every member has merged, and one it adds is cloned. The project commit is written last and records each merged member, and for every other member the pin the side that changed it holds (three-way against the merge base: both sides changing it alike keeps that pin; both changing it under one declared branch keeps the pin containing the other, and diverged pins print `pin` `unmerged`; sides declaring the member differently keep the pin of the side whose branch the merge keeps). A path a repo declares derived (`<path> merge=rwv-ours`) that both sides changed takes the upstream's version, in the project repo and in each member, as a rebase onto the upstream would; any other path both sides changed conflicts. Runs under an operation record: a conflict stops, listing each `rwv.toml` entry in conflict with the value on each side, `rwv pull --continue` resumes it, and `rwv abort` puts everything back. A merged `rwv.toml` that does not parse stops as `unparseable-project` `mid-operation`, the merge in progress with that file marked resolved; `rwv pull --continue` commits an `rwv.toml` marked resolved that parses in the merge |
| `--reset-to-upstream` | Move the project branch to its upstream, keeping the tip it leaves in a restore point (`rwv restore-point list`). A member's branch moves with `rwv update --remote --reset-to-upstream <m>`. Refused where the upstream is gone, a record lands into the branch, `rwv.toml` or `rwv.lock` is uncommitted, or the checkout has edits the move would overwrite. Runs under the operation record |
| `--keep <yours\|incoming\|text-merge\|working>` | With `--continue`, where the VCS left regions of `rwv.toml` in conflict: `yours` or `incoming` takes that side's value for every entry in them both sides changed differently, and writes the merge of both sides, marked resolved, what the VCS merged outside the regions standing as it merged it; refused where `rwv.toml` was edited since the stop. Where the check stopped a text merge of `rwv.toml` that differs from the merge of the values, `text-merge` marks that text merge resolved as the VCS made it and writes nothing, `working` marks `rwv.toml` as it stands in the working copy resolved, refused, changing nothing, where it does not read as a manifest, and `yours` or `incoming` refuses; the check's stop stands until one of these two settles it. Typed at any other stop, `text-merge` and `working` refuse. See [Recover from a sync conflict](../how-to/recover-from-sync-conflict.md) |
| `--continue` | Resume the pull a conflict stopped, from the workspace it runs in. `--merge-upstream` and `--reset-to-upstream` are refused beside it (`inapplicable-flag`), naming `rwv pull --continue` |
| `--allow-conflict-markers <path>` | With `--continue`, accept the conflict-marker lines a file marked resolved holds in this path of a repo, as a file that holds such lines on purpose does; repeat per path. Without it, a file marked resolved that still holds a marker refuses the resume (`conflict-markers-left`), naming the repo, path and line |
| `--abandon-interrupted` | Needs `--continue`. End each write this operation began that a kill or a failed step cut short and that can no longer be finished, because the checkout moved after it: the checkout is left as it stands, what the write held is kept as a restore point (`rwv restore-point list`), and the continue goes on. Without it, such a write refuses the continue (`interrupted-write-moved`), naming this flag and `rwv abort` |
| `-j N`, `--jobs N` | Parallel per-repo workers (default: `min(nproc, 8)`) |
| `--json` | Structured output: one JSON envelope with the fetch's records (`fetched`), the project branch's (`project`) and the update's (`outcomes`) |
| `--no-materialize` | As for `rwv update` |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

### `rwv sync [...]`

Take new work into the checked-out weave branch. In a feature, `rwv sync` takes in the branch its record lands into (the target); on any weave branch, `--from <branch>` merges that branch's history in. A declared branch takes nothing in without `--from`: it refuses as `target` `no target`. There is no positional argument; `rwv land` is the verb that lands a feature into its target.

**From the target.** Each `owned` or `fork` member the target's lock pins takes in its merge source: the tip of the branch the member lands on (its branch named after the target when the target is itself a feature, else the branch the entries declare), the newer of that branch and its upstream, or the target's pin where that branch exists nowhere. Commits that branch holds beyond the target's pin are listed, since the landing will pin them. A member with no new work follows its merge source: by fast-forward, or, where the merge source lacks the member's tip, by moving to it after a restore point. A member holding new work — commits its merge source lacks — is integrated as the target's `history` setting says, read from the target's own `rwv.toml` (the member's entry, else the top level): under `linear` and `ff-only` its work is rebased onto the merge source after a `rebased` restore point, and under `merge` the merge source is merged in, the member's branch as first parent. A range holding a merge commit is never rebased: under a rebasing setting it is integrated by a merge commit instead, reported `merged`. Where the target records no setting for a repo that needs one, the sync refuses as `history` `unset` unless `--history` gives one for this run; a `--history` differing from a recorded setting refuses as `history` `contradicted`. Then the project branch takes in the target's tip the same way, by the target's top-level `history`, and the lock is recorded and committed: each member's pin merged three ways against the merge base's lock, every member the sync moved at its new tip. `dependency` and `reference` members are not moved by the take-in; they are aligned afterwards to the lock the sync committed.

**The lineage rule.** A member holding new work, and one that would follow while another weave branch lands into this one, moves only when the branch it lands on contains its base: the newest commit of its first-parent chain that a lock in the target's history pins. Where it does not, the branch was rewritten under the member (amended, or rebased by a landing), and a sync that replays the member carries its own commits, those beyond the base, locked or not, onto the branch's tip instead. The same holds where the commit the workspace recorded taking in for the member, when it was made from its parent or at its last sync, is no longer on the branch, whatever the lock history shows: that recorded commit is then the base, which bounds the member's own commits where the branch's locks were rewritten with it. The carry is: one journaled step with the `rebased` restore point and starting states of any replay, which a conflict stops for `--continue` and `rwv abort` undoes; the line names the base and how many commits it carries. A sync that would merge the member, or one that would follow while the branch has dependents, refuses as `pin` `off lineage`, naming the base and the branch, with the fact `patch-equivalent` where commits on that branch carry the same changes. The rule judges on the pins this clone holds. A pin it lacks does not decide the base; where a lock commit of the target's history that the source's project branch does not reach holds it (a lock written since the two branches parted), `rwv sync` and `rwv land` report it once as `history pin absent`, naming the pin and its lock commit and saying that `rwv fetch` brings it, and an older one is not reported. A sync or landing on a clone that lacks a pin can therefore pass work that a clone holding the pin refuses as `pin` `off lineage`: with that note where the pin is from since the branches parted, and silently where it is older, as for work carried onto a published branch the target moved off before then. `rwv fetch` and a rerun catch either case wherever a branch or tag of the member's remotes still holds the pin; nothing catches it where none does. What lands brings back commits the target dropped, as merging them would in single-repo git. A clone that holds a pin judges by it wherever it stands in the history.

**`--from <branch>`.** Merges the branch's history in, whatever the setting: each member that lacks the branch's pin merges it as a merge commit with this branch's tip as first parent (a `--from` of the record's own target may fast-forward instead), then the project branch takes the branch in, with the relock. On a declared branch, a member the named branch declares on another branch is refused (`pin` `not on declared branch`) until that branch is declared here.

**Taking in a branch mid-operation.** `rwv sync` refuses (`op-in-progress`) while another workspace that has the branch it takes in checked out stands in an operation, naming that operation's `--continue` and `rwv abort`: a landing moves the project branch before its members, so until it ends the branch is part rewritten. What a workspace records it took in is only what it took from the branch its record lands it into; a `--from` for one run records nothing.

**`--target <b>` for one run.** Records, apart from that record and with the project clone, each repo's commit it took in of `<b>`; a landing of `<b>` records on it the branch it landed into and the project tip it left there. A later sync, plain or for one run but not a `--from`, judges each repo whose branch holds such a commit that the branch it takes in lacks. Where that branch holds a tip a landing of `<b>` left, that commit is the base, and the sync carries only the repo's own commits beyond it onto the branch's tip. Otherwise a sync that would replay the repo, and `rwv land`, refuse as `pin` `taken for one run`, listing `<b>`'s commits the repo holds; a landing of `<b>` that `rwv abort` undid has not landed. Once `<b>` has landed rewritten, `rwv land` refuses as `pin` `off lineage` until `rwv sync` has carried the work. A plain sync that took in `<b>`'s landing, carrying the repo's commits past it or merging with it, lets the take go, as it does a commit the repo no longer holds or that the target holds.

**After `rwv land --target <b>` for one run.** The landing records each repo's commit it left on `<b>`, and what each later replay of it by `rwv sync` or `rwv land` makes of it, on whichever branch. Where the branch taken in holds one of those, because `<b>` landed there, directly or by way of another branch, it is the base: the sync carries only what this branch made since, and `rwv land` refuses as `pin` `off lineage` until it has. Where it holds none, because `<b>` has not landed or gave the work up before it did, the work is this branch's own still: a sync replays it and `rwv land` lands it, each printing a line that says so. rwv does not see a rewrite made by git or on a host; where `<b>` landed one, the printed line names `rwv sync --taken-landed <b>`.

**`--taken-own <b>` and `--taken-landed <b>`.** rwv records a landing of `<b>` only where `rwv land` made it in this weave, and infers nothing from `<b>` being gone, so the operator states which is true. `--taken-own <b>`, on `rwv sync` and `rwv land`: what this branch took in of `<b>`, or landed into it, is its own now; the take is let go, and the commits are replayed or landed as this branch's own. `--taken-landed <b>`, on `rwv sync`: `<b>` has landed in the branch taken in by a way rwv did not see (squashed or rebase-merged on a host, or landed from another machine); only this branch's own commits are carried, and the tip that held the others is kept in a restore point the output names. The refusal prints both, each command stating every take the run refuses over, and offers landing `<b>` first, or `rwv sync --target <b>`, only while `<b>` stands. The op record keeps what was stated for `--continue`, and `rwv abort` puts the take back.

**`--recurse`.** Then syncs each workspace whose checked-out branch lands into this one, depth first, a branch before those landing into it, each as that workspace's own `rwv sync`: its own operation, continued or aborted there. Before anything moves, each workspace that would refuse whatever it takes in (an operation standing there, uncommitted edits in a checkout of it) is printed with the branches beneath it, which are skipped. A workspace whose sync refuses or stops has the branches beneath it skipped, and the rest go on; one already at its target's tip changes nothing, and the walk goes on beneath it. A branch checked out nowhere that holds its target's tip is walked through; one that lacks it is reported, naming the `rwv workweave create` that opens it, and the branches beneath it skipped. Each branch that did not take in its target is listed at the end, and the run exits 3. Refused with `--from`, `--target`, `--history`, `--reset-to-target`, `--continue`, `--keep`, `--take-as-finished` and `--json`.

**`--reset-to-target <repo>`.** Moves the named repo's branch to its merge source instead, skipping the lineage rule and the push-branch judgment for it: a member to the tip of the branch it lands on, `projects/<name>` to the target's tip with the target's lock. The tip it leaves is kept as a restore point, and the new work it drops is listed with the commands that copy it back or merge it in.

After the take-in, members a new entry set drops are pruned, missing ones are cloned, and every member is aligned as [`rwv update`](#rwv-update-) aligns it. Where the take-in changed an input of the project the weave root presents — `rwv.toml`, `rwv.lock`, or a member's manifest an enabled integration reads — `rwv sync` says so and names `rwv materialize`; sync runs no install hooks.

Every refusal is judged before anything moves, and all of them are reported together:

| Axis | State | When |
|---|---|---|
| `target` | `no target` | The branch is declared and `--from` names nothing to merge |
| `target` | `gone` | The target exists neither here nor on a remote |
| `target` | `record changed` | The branch's record changed since this workspace last saw it; `rwv update` accepts the new one |
| `target` | `dependent lacks the tip`, `dependent checked out elsewhere`, `dependent on another machine` | Another weave branch lands into this one, the sync would rewrite the commits that branch's work is built on, and it can neither be carried along nor left where it stands (see [history and lineage](../explanation/joints/history-and-lineage.md#stacks)). Where the sync takes in a branch other than its record's target (`--target <T>`), the refusal offers `rwv sync --from <T>`, which merges and rewrites nothing |
| `name` | `no-such-branch` | `--from` names a branch that exists nowhere |
| `history` | `unset` | A repo needs more than a fast-forward, the target records no `history` for it, and no `--history` gives one |
| `history` | `contradicted` | `--history` differs from the setting the target records for a repo |
| `pin` | `off lineage` | A member's base is not on the branch it lands on (above) |
| `pin` | `taken for one run` | A repo the sync would replay holds commits it took in for one run from a branch that has not landed in the branch taken in (above) |
| `pin` | `backwards` | A member's checkout does not contain the pin this branch's lock holds for it, and [`rwv lock`](#rwv-lock) would not follow it there either. The `rwv member pin` the refusal prints moves it by name. A branch that was reworded, amended or rebased off its pin is followed: a sync that takes something in records its tip and says so, and one that takes in nothing leaves the lock as it is. A member `--reset-to-target` names is not judged |
| `pin` | `none` | This branch's lock has no entry for a member, as `rwv land` refuses it |
| `pin` | `unmerged` | This branch and the target each decided about a `dependency` or `reference` member, and taking either side would undo the other's decision: one took its pin back and the other moved it, the target removed it and this branch moved its pin, or neither pin contains the other. See [the lock across a merge](../explanation/joints/history-and-lineage.md#the-lock-across-a-merge) |
| `pin` | `unreachable` | The target pins a commit this clone lacks; `rwv fetch` looks for it |
| `pin` | `not on declared branch` | `--from` on a declared branch, for a member the named branch declares elsewhere |
| `push-branch` | `behind` | A branch the sync would move is behind its push branch: take that in first |
| `push-branch` | `diverged` | A branch the sync would move, or the target, has diverged from its upstream. Where everything it holds beyond its push branch is already on the branch it lands on, the divergence is reported as the fact `landed` and the sync goes on; where only a superseded tip of the upstream reaches it (the fact `rewritten`), or it holds commits never pushed, it refuses |
| `protected` | `declared` | A rebase, follow or reset would rewrite a member branch some weave branch declares |
| `edits` | `dirty` | A repo the sync would move holds uncommitted changes to tracked files |
| `checkout` | `in another workspace` | A member branch the sync would move is checked out in another workspace |
| `alignment` | (any) | A member is not where the branch expects it; `rwv update` puts it there |

`inapplicable-flag` refuses `--history` with `--from`, a `--reset-to-target` naming a repo the sync takes nothing into, `--taken-own` or `--taken-landed` naming a branch this one holds no take of, both naming one branch, and either with `--from`; `--target` with `--from` is a usage error, exit 2. `rwv sync` contacts no remote, as the VCS's own merge or rebase of a local branch contacts none (for git, `git merge` and `git rebase`): the target, each branch it moves and their upstreams are read as last fetched, and work a remote holds comes in by `rwv fetch` or `rwv pull` first. A branch the sync moves while a remote holds commits it lacks is caught by `rwv push`, which refuses a branch behind or diverged from its push branch.

A conflict stops the sync with its op record kept (`op-parked`), naming the checkout: resolve it, then `rwv sync --continue`, or `rwv abort` to put every repo back at its starting state. Where `rwv.toml` is unmerged the stop lists each entry in conflict in the regions the VCS left, and `rwv sync --continue --keep yours` or `--keep incoming` writes the merge of both sides, marked resolved, taking that side for each; what the VCS merged outside the regions stands.

Where the VCS merges the project repo's `rwv.toml` as text with no conflict, the sync checks the result against the merge of both sides' values. Under `merge` the merge is checked before it is committed; a text that parses and differs stops the sync with its working file as the VCS merged it, listing each entry that differs. Under `linear` the replay runs as the VCS's rebase runs it (for git, `git rebase`), and once it has finished the replayed tip's `rwv.toml` is compared with the merge of the values of the merge base, the commit replayed onto and the branch's tip before the replay; where it parses and differs the sync stops as `edits` `replay differs`, listing each entry. Only entries at most one side changed are compared; an entry both sides changed keeps the VCS's text, as it merged it, and where the sync stops for another entry it is listed too where the text holds one side's value. The commits the replay wrote before the tip are not checked. The replayed tip is checked however the replay's own conflicts were resolved. Where the two sides have more than one merge base, the bases are first merged by their values, as the VCS merges its bases before it merges the two sides, and the text merge is compared with the merge over that. An `rwv.toml` the operator marks resolved at the tip stop that does not parse is not taken: the bare continue stops again with the parser's error. A dependent branch the sync carries along gets the same comparison of its replayed tip; where it differs the dependent is not moved, and a line names it and the `rwv workweave create` that opens it, where `rwv sync` stops on its own tip. At either stop rwv writes nothing to `rwv.toml`. At the merge check the stop stands until `--keep text-merge` marks the text merge resolved as it stands, refused where the working file was edited, or `--keep working` takes the working copy's `rwv.toml`; nothing marked resolved settles it, and a merge concluded with the VCS directly meanwhile is refused at the next continue until `--keep text-merge` keeps it or `rwv abort`. At the tip the bare `rwv sync --continue` refuses until an `rwv.toml` is marked resolved, which is taken whole, and `--keep text-merge` keeps the tip, refused where another file is marked resolved; once settled, the replayed tip is not judged again in that operation. A merge made by hand (for git, `git merge`), or on a forge, is not checked.

A merge or rebase of the project repo that merges `rwv.toml` as text without a conflict, into a file that does not parse, stops the sync as `unparseable-project` `mid-operation`, its op record kept, naming the file and the parser's error. Under `merge` the merge is left in progress with the merged file marked resolved; under `linear` the rebase has finished and the replayed tip holds it. Edit `rwv.toml` until it parses and mark it resolved, then `rwv sync --continue`: a merge commits the file in the merge, and a rebase makes it part of the replayed tip, which the rebase wrote and nothing has published. While the file marked resolved does not parse, `--continue` stops the same way. `rwv abort` puts every repo back. Only the result is read: a commit of the rebased range whose `rwv.toml` does not parse, followed by one whose does, is replayed as it is, as git replays any commit, and `rwv cherry-pick` refuses it as `unparseable-project` `commit`. A fix marked resolved goes into the replayed tip alone; where earlier replayed commits keep an `rwv.toml` that does not parse, the stop says how many, and they land as the replay wrote them.

| Flag | Effect |
|---|---|
| `--from <branch>` | Merge this weave branch's history in for one run, as a merge commit, whatever the setting |
| `--target <T>` | Take in `T` instead of the record's target, for one run, into every repo the sync moves: each member takes in its receiving branch as `T`'s own mode names it (its branch of `T`'s name where `T` is a feature, else the branch the entries declare), as `rwv land --target` lands into them; the record is unchanged, and so is what the workspace records it took in |
| `--reset-to-target <repo>` | Move this repo's branch to its merge source after a restore point, listing the new work it drops; repeat per repo. `projects/<name>` names the project branch |
| `--taken-own <branch>` | What this branch took in of `<branch>`, or landed into it, by a one-run `--target` is its own now: let the take go, and replay those commits as this branch's own. Repeat per branch |
| `--taken-landed <branch>` | `<branch>`, taken in or landed into by a one-run `--target`, has landed in the branch taken in by a way rwv did not see: carry only this branch's own commits, keeping the tip that held the others in a restore point. Repeat per branch |
| `--history linear\|merge\|ff-only` | How a repo holding new work takes in, for this run, where the target records no `history` for it; a value differing from a recorded one is refused |
| `--keep <yours\|incoming\|text-merge\|working>` | With `--continue`, where the VCS left regions of `rwv.toml` in conflict: `yours` or `incoming` takes that side's value for every entry in them both sides changed differently, and writes the merge of both sides, marked resolved, what the VCS merged outside the regions standing as it merged it; refused where `rwv.toml` was edited since the stop. Where the check stopped a text merge of `rwv.toml` that differs from the merge of the values, `text-merge` marks that text merge resolved as the VCS made it and writes nothing, `working` marks `rwv.toml` as it stands in the working copy resolved, refused, changing nothing, where it does not read as a manifest, and `yours` or `incoming` refuses; the check's stop stands until one of these two settles it. Typed at any other stop, `text-merge` and `working` refuse. See [Recover from a sync conflict](../how-to/recover-from-sync-conflict.md) |
| `--continue` | Resume a sync a conflict stopped, after resolving it; every parameter comes from the op record. `--from`, `--target`, `--reset-to-target`, `--taken-own`, `--taken-landed`, `--history`, `-j` and `--json` are refused beside it (`inapplicable-flag`), naming `rwv sync --continue` |
| `--allow-conflict-markers <path>` | With `--continue`, accept the conflict-marker lines a file marked resolved holds in this path of a repo, as a file that holds such lines on purpose does; repeat per path. Without it, a file marked resolved that still holds a marker refuses the resume (`conflict-markers-left`), naming the repo, path and line |
| `--abandon-interrupted` | Needs `--continue`. End each write this operation began that a kill or a failed step cut short and that can no longer be finished, because the checkout moved after it: the checkout is left as it stands, what the write held is kept as a restore point (`rwv restore-point list`), and the continue goes on. Without it, such a write refuses the continue (`interrupted-write-moved`), naming this flag and `rwv abort` |
| `--take-as-finished` | Needs `--continue`. Take the branch of each repo whose rebase result no record of the rebase accounts for (its plan edited by hand, its record file deleted, a commit the rebase did not make) as the integration's result, as it stands: the relock pins it, no pin elsewhere is moved by a guess at which commit became which, the operation records the tip it took for that repo, and the rebased restore point of the tip the rebase left outlives the operation. A carry's result is not taken this way. Without it, such a result refuses the continue (`replay-unrecorded`), naming this flag and `rwv abort` |
| `--json` | Structured output: one JSON envelope |
| `-j N`, `--jobs N` | Align up to N members in parallel once the take-in is done (default: 1, unlike the other per-repo verbs' `min(nproc, 8)`: each checkout runs that repo's VCS hooks (for git: post-checkout), which may print to the terminal or prompt on it, so run side by side they would share it) |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

`--json` prints `{"$schema": "...", "outcomes": [], "placements": [...], "members": [...], "complete": ..., "refused": [...], "advisories": [...]}`: `placements` says how the files of each checkout the sync moved were placed, `members` lists the checkouts a dropped entry pruned or failed to prune, `refused` carries each judged line with its choices, and `advisories` carries `derived-state-stale` when the take-in changed a materialized input. See `rwv explain sync`.

**A checkout the sync could not prune.** A member the new entries drop is pruned once every repo has taken in, and the prune is refused for a checkout holding uncommitted changes, commits nothing else reaches, or the weave's only copy of its store. The refusal does not stop the sync: it finishes and clears its op record, then exits 1, naming each checkout still on disk:

```
Error: sync completed: replay and relock finished and the op record is cleared, so `rwv abort` does not apply. Pruning was refused for 1 member checkout the manifest no longer names, and it is still on disk:
  local/owner/extra
Re-running sync will not prune it. Once nothing in it is needed, remove it with:
  rwv member remove local/owner/extra --delete
```

**Exit codes:** `0` when the sync completes or has nothing to take in; `1` when it refuses or stops on a conflict (op record kept; `--continue` or `rwv abort`); `3` when it completes and leaves the checkout of a dropped member where it is, for what it holds (op record cleared), and under `--recurse` when a branch of the tree did not take in its target, each listed at the end. Under `--json` the envelope's `complete` field tells a stopped sync from a completed one.

### `rwv fetch [...]`

The pruning fetch of every remote of every repo in the project: the project repo and each member present on disk. It brings branches and tags into each object store, drops the remote-tracking branches a remote no longer has, and reports what moved. It moves no local branch, no checkout and no lock. In a repo configured to prune tags (git: `fetch.pruneTags = true`) it also deletes every local tag the remote lacks, names each, and keeps one that was the last hold on a commit in a restore point first. No other verb brings, moves or deletes a repo's tags, whatever the repo is configured to do; in a submodule any verb that fetches may bring a new tag, and none moves or deletes one.

A member's clone that lacks its url remote (the remote that has the member's `url`) gets one before the fetch, named by the url's owner segment. When that name already holds another url, the run refuses before it adds or fetches anything: `name` `taken`, naming the remote and both urls, with the choice to configure where the repo pushes and pulls.

A repo's fetch holds the claim on its object store, so fetches into one store run one at a time and parallel seats wait on each other instead of failing on a ref lock. A remote-tracking branch that moved to a tip not descending from the old one is `rewritten`, and its old tip is kept as a restore point marked `superseded`, which `rwv restore-point list` shows and `rwv restore-point drop` drops. A branch the remote deleted is `pruned`, which supersedes nothing. A member not on disk is reported `skipped`; `rwv update` clones it. A repo whose remote could not be completed is `unconfirmed`, the cause named, and the run exits 1 with `partial-run-aborted` after trying every repo.

A tag the remote moved is taken and reported, or kept where a live lock pins the commit the repo holds it at; `--json` lists each under `moved_tags`.

A member with a remote also reports each commit that some project's live lock pins, on any local or remote-tracking branch of the project repo, that no remote-tracking branch of the member reaches after the fetch: `pin` `off remote`, listing the locks that pin it. Choices print only in a workspace whose checked-out branch's lock holds the pin: publishing it for a feature's, pinning another commit for a declared branch's. A pin held elsewhere is reported with the choice to wait. The report changes nothing and does not change the exit status.

| Flag | Effect |
|---|---|
| `--role` / `--repo` | Selector filters (see [Selector grammar](#selector-grammar)). A selector narrows the fetch to the members it names and leaves the project repo out |
| `-j N`, `--jobs N` | Parallel per-repo workers (default: `min(nproc, 8)`; `-j 1` for serial execution) |
| `--json` | Structured output: one JSON envelope, whatever `-j` is |
| `--project <name>` | Fetch this project instead of the active one (does not change `.rwv-active`) |

`--json` emits the envelope `{ "$schema": "...", "repos": [...] }` once every repo is done, with `repos` listing the project repo first and then the members by path, each with `status` (`fetched` / `unconfirmed` / `skipped`), `moved`, `moved_tags` and `pins_off_remote`. See `rwv explain fetch`.

### `rwv update [...]`

Clone the members missing on disk, then align the rest with the branch the project repo has checked out. Each member goes where that branch's record, its member entries and its lock say it sits (the expected state), and the workspace records the branch it aligned for. It never advances a pin and never writes the lock; [`rwv update --remote`](#rwv-update---remote-) is the form that does. Run it from the weave root or a workweave.

This is the repair after members drift or go missing: a manifest entry pointing at a missing clone (the `missing-canonical-clone` and `dangling-reference` findings from `rwv doctor` point here), a raw checkout in a member, a workweave lacking a member's worktree, a project repo switched with the VCS. With no project active and exactly one project in the weave, it updates that project and then activates it, printing `rwv update: activating project '<name>', the only project in this weave (none was active)`; with several, it refuses with `no-active-project` unless `--project` names one, which is then not activated. The members move together or not at all; a missing clone comes before that, each by itself.

A member's expected state:

| Workspace and role | Expected state |
|---|---|
| A declared branch, or a `dependency` or `reference` member of a feature | On the branch its entry declares when that branch or its upstream reaches the pinned commit and the branch is not checked out in another workspace; else detached at the pin |
| A feature: an `owned` or `fork` member | On the feature's own branch, created at the pin where it is missing |
| A detached workspace | Detached at the pin |
| No lock entry | On the declared branch as found; where it is found nowhere, left where it is |
| A pin no ref in the clone reaches | Left where it is, reported as `pin` `unreachable` |

A member on its branch behind the pin is fast-forwarded to it; one ahead of it stays where it is. A member detached because its branch is checked out in another workspace carries the fact `checkout`, naming where, and nothing moves that branch. A member on a branch other than the expected one moves off it only when every commit it holds stays on some other ref: its branch is a declared branch or named after a recorded weave branch, or no commit it holds is left on no other branch, remote-tracking branch or restore point. A member that moves off another branch is reported as `moved from <branch>`. A member that cannot move is reported on the `alignment` axis with the commits that would be left, and so is one with an edit or a new file in the way of its move, one that has to move with an operation in progress, and one whose branch takes in from a branch of another name (`push-branch` `foreign upstream`); an edit that the move does not touch goes along. `update` leaves each of these for the choices the report prints, moves the others, and exits 3; so it does for a clone or a pin that its remote does not give. A change to the checked-out branch's record made elsewhere is reported as `target` `record changed`, and an update that leaves no member without its checkout stores the new record, which accepts it (see `rwv branch set-mode`).

| Flag | Effect |
|---|---|
| `--role` / `--repo` | Selector filters (see [Selector grammar](#selector-grammar)). A run with a filter does not record the branch the workspace aligned for |
| `-j N`, `--jobs N` | Parallel per-repo workers (default: `min(nproc, 8)`; `-j 1` for serial execution) |
| `--json` | Structured output: one JSON envelope, whatever `-j` is |
| `--project <name>` | Update this project instead of the active one. `.rwv-active` changes only where it names none and this is the weave's only project. A project the weave root does not present moves none of the members it shares with the one it does, as set out below |
| `--no-materialize` | Skip the install hooks of the activation an update performs when it selects the weave's only project; `.rwv-active` and the weave-root links are still written. With a project already active, an update activates nothing and the flag has no effect |

A member the project and the project the weave root presents both list has one checkout. Given `--project` for a project the weave root does not present, `update` refuses the run, before anything moves, over a shared member that is not aligned for that project: as `alignment`, offering `rwv activate <project> --update`, or as `edits` when the member holds uncommitted changes or an operation in progress. Members only the named project lists align as usual, and so does a shared member already aligned for it. `rwv pull --project` and `rwv update --remote --project` refuse the same way.

`--json` emits the envelope `{ "$schema": "...", "outcomes": [...], "judged": [...] }` once every repo is done, with `outcomes` sorted by repo path, whatever `-j` is; each outcome carries `moved_from` and `facts` where they apply, and `judged` carries the members left where they were. See [JSON envelope convention](#--json-envelope-convention) and `rwv explain update`.

### `rwv update --remote [...]`

**The form that gets the latest.** Advance each member repo to its branch HEAD on the remote, then record the advanced tips in `rwv.lock`. Maps semantically to `cargo update` / `npm update`. The pruning fetch it runs first is the one `rwv fetch` runs.

The advance is a **fast-forward of the branch the checkout is on**, not a checkout of the tip: in the primary weave, that branch must be the local counterpart of the one `branch` declares, and `update --remote` refuses when the checkout is on any other branch, naming `rwv update`. On a feature branch, an `owned` or `fork` member advances its feature branch from that branch's own upstream (the same-named branch on a remote), never from its declared branch: taking the target's work in is `rwv sync`'s. A feature branch with no upstream has nothing to take in, and one that takes in from a branch of another name refuses as `push-branch` `foreign upstream`. A `dependency` or `reference` member advances on its declared branch; where that branch is checked out in another workspace it advances detached to the upstream's tip, moving no branch, and the lock records that tip. A branch that is ahead of its upstream has nothing to take in. One that has diverged refuses as `push-branch` `diverged`, with nothing changed, unless `--merge-upstream` merges it with its upstream (first parent the upstream; a branch no checkout has attached merges as refs; a conflict there is refused, naming that a workspace with the branch checked out is where to run it) or `--reset-to-upstream <repo>` moves it to its upstream, keeping the tip it leaves in a restore point. Where that branch is checked out nowhere and holds its upstream's tip, by the merge, the reset or already, the lock records the branch's tip, and a checkout detached at a commit that tip holds, or at the tip the reset left, moves to it, still detached; a checkout attached to another branch refuses before anything moves, as `alignment` `on branch`, naming `rwv update`, which returns it to the expected branch. A member named bare, `<m>`, means the branch this workspace expects for it and no other. Outside a feature, a member branch other than that one which a commit of the project branch's unpushed range declares, which `rwv push` publishes, is named `<m>:<branch>`: `--repo <m>:<branch>` with `--merge-upstream` merges it, `--reset-to-upstream <m>:<branch>` resets it, each as refs where it is off its upstream (where its merge as refs would conflict, the merge refuses `push-branch` `diverged` and offers the routes that need no merge: the reset alone where the expected branch already holds each of its unpushed commits, by ancestry or by a copy that records its source; else copying them onto the expected branch, recording their source, then `rwv lock --commit` and the reset, or publishing the branch's tip under a name you choose, then the reset; each project commit of the unpushed range whose pin the reset leaves only a restore point holding is listed), and the lock records nothing of it; a member named only this way keeps its expected branch where it is, and a diverged one named with neither flag refuses as `push-branch` `diverged`. `<m>:<branch>` refuses (`inapplicable-flag`) where the branch is the one this workspace expects (name it `<m>`), where no commit of the unpushed range declares it, where it does not exist here, where a checkout holds it, or where it takes in from no upstream; a `glob:` or `re:` pattern takes no `:<branch>` and refuses one. For a feature's `owned` or `fork` member, `--merge-upstream` first applies the lineage rule: an upstream that lacks the base the member's work is built on refuses as `pin` `off lineage`, before anything moves. Both run under an operation record: a conflict stops, `rwv update --remote --continue` resumes, and `rwv abort` puts everything back. Inside a workweave the same fast-forward rule applies to the workweave's own branch, and a divergence points at `rwv sync` rather than at a flag. An already-detached member stays detached, unless the repo is stopped mid-rebase / mid-merge / mid-bisect, which refuses.

The lock records the members the run advanced and no others, every other pin as it was. An uncommitted edit in a member stays as it is and out of the lock, which records the commit the member is at; one in a file the move would write, or any where `--merge-upstream` merges, leaves the member where it stands with its pin as it was: the run names it, moves the others, writes the lock and exits `3`. Every member is asked before one moves. A pin a person set stays too, as under [`rwv lock`](#rwv-lock), unless `--reset-to-upstream` names its member; the run names each, lists it in `left_pins` under `--json`, and exits `3` where the checkout is at another commit. A member with no pin takes its upstream's tip as its first pin. The pin a member would take is its branch's own tip where the branch holds its upstream's tip already or `--merge-upstream` merges the two, else the upstream's tip. One that does not descend from the pin the lock holds, or a pin no ref here reaches, would move the pin backward: the run refuses (`pin` `backwards`) after the fetch and before any member moves, whatever `--repo` names; `rwv member pin` is the verb that moves a pin backward by name, and so is `--reset-to-upstream <repo>` for the member it names, reported as `re-pinned <old> to <new>, by name`. A declared branch that exists nowhere after the fetch, locally or on a remote, refuses at the same point as `name` `no-such-branch`, as `rwv lock --commit` refuses it.

`advanced N repo(s)` counts repos whose SHA actually changed.

| Flag | Effect |
|---|---|
| `--remote` | Selects this form |
| `--role` / `--repo` | Selector filters; they select the members advanced and recorded |
| `-j N`, `--jobs N` | Parallel per-repo workers (default: min(nproc, 8)) |
| `--json` | Structured output: one JSON envelope, whatever `-j` is |
| `--merge-upstream` | Merge each acted-on member branch that has diverged from its upstream, and each branch a commit of the unpushed range declares, as refs. A path the member declares derived (`<path> merge=rwv-ours`) that both sides changed takes the upstream's version, as a rebase onto the upstream would. Needs `--remote` |
| `--reset-to-upstream <repo>` | Move this member's branch to its upstream, keeping the tip it leaves in a restore point; repeat per repo. Refused where the upstream is gone or a record lands into the branch. Needs `--remote` |
| `--continue` | Resume the update a conflict stopped. Needs `--remote`. `--merge-upstream` and `--reset-to-upstream` are refused beside it (`inapplicable-flag`), naming `rwv update --remote --continue` |
| `--allow-conflict-markers <path>` | With `--continue`, accept the conflict-marker lines a file marked resolved holds in this path of a repo, as a file that holds such lines on purpose does; repeat per path. Without it, a file marked resolved that still holds a marker refuses the resume (`conflict-markers-left`), naming the repo, path and line |
| `--abandon-interrupted` | Needs `--continue`. End each write this operation began that a kill or a failed step cut short and that can no longer be finished, because the checkout moved after it: the checkout is left as it stands, what the write held is kept as a restore point (`rwv restore-point list`), and the continue goes on. Without it, such a write refuses the continue (`interrupted-write-moved`), naming this flag and `rwv abort` |
| `--commit` | Commit `rwv.lock` together with the integration files regenerated against the new tips, and with `rwv.toml` when it has uncommitted changes. Other uncommitted changes in the project repo stay out of the commit and as they are, named in one line. Needs `--remote` |
| `-m` / `--message <msg>` | The commit message for `--commit`, in place of the generated summary. Without `--commit` it is a usage error (exit 2) |
| `--no-materialize` | Skip the install hooks of the regeneration `update --remote` runs at primary; `rwv materialize` runs them later. Inside a workweave `update --remote` runs no hooks either way |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

A repo that fails to advance fails the run: the repos that did advance stay where they moved, the lock is not written, and the run exits 1 with `partial-run-aborted`.

`--json` emits one JSON envelope whose `repos` lists one record per repo with `path`, `absolute_path`, `branch`, `kind` (`updated` / `up-to-date` / `failed`), `old_sha`, `new_sha`, and `error`. See `rwv explain update`.

### `rwv cherry-pick <project-rev> [-m <n>] [--except <repo>]... [--json] [--project <name>]`

Port one project commit onto the checked-out feature: what `<project-rev>` introduced, applied as new commits in each repo it moves. To port a fix into a line, run it in a feature whose target is that line, then land the feature. `<project-rev>` is any revision the project repo resolves as last fetched; one naming nothing refuses as `name` `no-such-branch`. A declared branch refuses as `target` `no target`, naming `rwv branch create <W>` and `rwv workweave create <ww>`.

The commit's `rwv.lock` is read against its parent's; for a merge commit, against the parent `-m <n>` names (from 1). A merge commit without `-m`, an `-m` naming a parent the commit lacks, and an `-m` on a commit that is no merge refuse as `port` `mainline`, the parents listed.

- **`owned` and `fork` members.** For each member whose pin the commit moves, the commits the new pin reaches and the old one does not, less those this branch already holds (itself, or as a copy whose change is the same, such as one made before the commit was rebased), are copied onto the member's branch here oldest first, each recording the commit it copies (git: `cherry-pick -x`). A copy that comes out empty, its change already here, is dropped and reported. Commits the old pin reaches that this branch holds neither itself nor as such a copy are not brought by the port; they are reported `not ported`, with the old pin, so the project commits that pinned them can be ported first. Where the new pin is a merge whose parent `-m` names is the old pin, that merge is copied against the same parent instead, so a landing made by merge ports whole. Any other merge in the commits to copy refuses (`port` `merge in range`). The member must sit at this branch's pin (`pin` `ahead` or `unpinned` refuse, naming `rwv lock --commit`).
- **`dependency` and `reference` members** are never copied: the new pin is carried by name, as `rwv member pin` would set it, and must be on the member's declared branch or its upstream (`pin` `not on declared branch`). A pin here that already reaches it is kept. The project commit records each carried pin in its `Rwv-Repin` annotation, verb `cherry-pick`; a pin that the picked commit records as set by a person, or as one nobody can say who set, keeps that word, so `rwv lock` leaves it where it is.
- **Refused per member:** a pin the commit moves backward, a diverged change included (`port` `backward`, listing the commits it drops), a member this branch does not list (`port` `not listed`), and a pin this clone lacks (`pin` `unreachable`). A member the commit adds or removes, or one its parent does not pin, has no range: its pin here stays, reported.
- **Entries are never ported.** Each change the commit made to a member entry (`branch`, `url`, `role`, `history`, `recurse-submodules`; the member added or removed) or to the top-level `history` is reported `not-ported`, with the parent's value, the commit's and this branch's, and the setter that would port it. This branch's entries and `history` stay as they are. The other top-level tables (`[integrations]`, `[workweave]`) port as content: a table only the commit changed is taken, and one both sides changed that git conflicts on stops the port with `rwv.toml` unmerged, holding this branch's tables, for you to set as wanted and mark resolved. Where the VCS merged such a table's text with no conflict, the text is first compared with the merge of both sides' values of the commit's parent, this branch's tip and the commit, as `rwv sync` compares its text merges; where it does not parse or differs, the port stops with the VCS's text merge in place, untouched, listing what differs, and the stop stands until `rwv cherry-pick --continue --keep text-merge` keeps that text merge or `--keep working` takes `rwv.toml` as it stands in the working copy; nothing marked resolved settles it. `--keep working` commits that file byte for byte, entries and `history` included, and leaves the working copy as it is. At a conflict git left, `rwv cherry-pick --continue` commits the `rwv.toml` marked resolved, with this branch's entries and `history` and every other line as you wrote it, and reports each entry or `history` you changed there by hand `not-ported` with its setter, first keeping the `rwv.toml` you resolved in a restore point whose `rwv restore-point show` line it prints; an edit saved after it was marked stays in the file, uncommitted.

**The project commit**, last, applies the commit's other project files, writes the relock (each copied member's new tip, each carried pin, each `--except` member's tip; the commit's own `rwv.lock` is never picked), and keeps the commit's message and author, recording the commit it mirrors in its `Rwv-Picked-From` annotation. A commit leaving nothing to port makes no commit and says so, so running it again after a completed port changes nothing.

Every refusal is reported before anything moves. The copies run under an op record: a conflict in a member's copy or a project file stops the port with the backend's hint up to marking it resolved; resolve and mark it resolved, then `rwv cherry-pick --continue`, or `rwv abort` to put every repo back. `--continue` rechecks each repo first: a member switched to another branch refuses (`head-not-on-branch`); a commit made by hand on a branch during the stop is taken in, the port copying on top of it, as every `--continue` takes one in. A member a refusal names can be ported by hand from the commits the refusal lists, then left out of the rerun with `--except`, which records it as it stands. Where a file stands in the way of a later copy, git refuses to begin it, and going on would leave that commit out: the port stops there, `--continue` says the same again, and the way on is to move the file aside, `rwv abort`, and the port again. Where the commit was copied by hand since, `--continue` goes on from that copy. Resetting or setting aside the answer at a conflict (git: `git reset`, `git stash`) makes the backend forget which commit it had stopped at, and the port refuses there too: `rwv abort` and the port again, or skip that commit (git: `git cherry-pick --skip`) and `--continue`, which leaves it out. At the last of several commits git forgets the whole stop, so `--continue` ends the port without that commit and reports `no copy of <commit> was made here`.

| Flag | Effect |
|---|---|
| `-m <n>` / `--mainline <n>` | Pick a merge commit against its parent `n` (from 1) |
| `--except <repo>` | Leave this member out of the port, lifting its refusals: its checked-out tip is recorded as `rwv lock` records it, forward only (`pin` `backwards` otherwise); a member this branch does not list records nothing. Repeat per member. One the commit does not move refuses (`inapplicable-flag`) |
| `--continue` | Resume after resolving a conflict. Every parameter is read from the op record; a project revision, `-m` and `--except` are refused beside it (`inapplicable-flag`), naming `rwv cherry-pick --continue` |
| `--allow-conflict-markers <path>` | With `--continue`, accept the conflict-marker lines a file marked resolved holds in this path of a repo, as a file that holds such lines on purpose does; repeat per path. Without it, a file marked resolved that still holds a marker refuses the resume (`conflict-markers-left`), naming the repo, path and line |
| `--abandon-interrupted` | Needs `--continue`. End each write this operation began that a kill or a failed step cut short and that can no longer be finished, because the checkout moved after it: the checkout is left as it stands, what the write held is kept as a restore point (`rwv restore-point list`), and the continue goes on. Without it, such a write refuses the continue (`interrupted-write-moved`), naming this flag and `rwv abort` |
| `--keep <text-merge\|working>` | With `--continue`, where the check stopped a text merge of `rwv.toml` that differs from the merge of the values: `text-merge` marks that text merge resolved as the VCS made it, writing nothing, and `working` marks `rwv.toml` as it stands in the working copy resolved, the port's commit holding it byte for byte, refused, changing nothing, where it does not read as a manifest. Typed at any other stop, it refuses |
| `--json` | One JSON envelope: per member the commits copied (old and new ids), dropped and left out; the pins carried; each `--except` member's recorded tip; each `not-ported` change; the project commit |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

**Exit codes:** `0` when the port completes or there is nothing to port; `1` when it refuses or stops on a conflict (op record kept; `--continue` or `rwv abort`).

### `rwv land [--target <T>] [...]`

Land the checked-out feature into the branch its record lands into (its target), or into `--target <T>` for one run; the record is unchanged. The tip a receiving branch or the target lands on is the newer of it and its upstream as last fetched, so a target behind its upstream takes the upstream in, fast-forward only, and reports what it took in: the upstream's commits, each pin they changed (`re-pinned` where backward) and each member entry they changed (`member-changed`); a pin the upstream's lock holds that this clone lacks refuses (`pin` `unreachable`, naming `rwv fetch`). The work is composed in this workspace, as the target's `history` setting says for each repo: each `owned` or `fork` member holding work its receiving branch lacks is rebased onto that branch's tip under `linear`, joined with it by a merge commit whose first parent is the receiving tip under `merge`, and refused under `ff-only` (`history` `not fast-forward`, naming `rwv sync`); the project branch likewise with the target's tip, by the top-level setting; then the lock is recorded. Any other member is not moved, and its pin is merged three ways against the merge base's lock: the feature's pin where only the feature changed it, else the target's. Commits a moved member's receiving branch holds beyond the target's pin, and commits an unmoved member's new pin holds beyond it, are listed, since the landing pins them; under `--json` each is in `reports` as `beyond-pin`, and an unmoved member's outcome is `no-op`. A repo whose branch holds the receiving tip on its first-parent chain fast-forwards and reads no setting; one holding it only through a merge's second parent lands by a merge commit, first parent the receiving tip, under every setting. A range a rebase would replay that holds a merge commit is never rebased: it lands by a merge commit, reported `merged`. A repo that needs a setting the target does not record refuses (`history` `unset`) unless `--history` gives one for this run. Then, where the target is checked out, each receiving branch and the target fast-forward in their checkouts, each on the branch the landing planned and to exactly what it composed; the target is reported `push-branch` `ahead` where its push branch lacks the landing, naming `rwv push --branch <T>` (under `--json`, `push-branch-ahead` in `reports`); a resumed landing repeats these reports; that workspace aligns, and this workspace's members follow the target's new pins. A receiving branch checked out in a third workspace (the primary or another workweave, whichever project it presents) fast-forwards in place in that checkout, which must be clean (`edits`); the landing leases that workspace while it runs, and `rwv abort`, run in the landing's own workspace or in a workspace it leases, puts the checkout back with the rest (where that checkout has since been moved off the branch onto a tip the landing did not write, it puts the branch back as a ref and leaves the checkout as it stands), rolling the landing back whole or refusing before anything moves, naming what is in the way and the command that ends it (once the landing has released the target's workspace, or the third workspace, `rwv abort` typed there takes up only a landing whose retire is recorded as stopped, and otherwise refuses, printing `rwv -C <workspace> abort` for the landing's own workspace); a receiving branch checked out anywhere else refuses (`checkout`). For a project the target's workspace does not present (an inactive project), a member the presented project shares is that project's checkout: the landing judges neither its pin nor its alignment, fast-forwards it only where it is on the receiving branch, else moves the receiving branch as a ref or in place; the alignment that follows names `rwv activate <p> --update` for a shared member it may not move, and each `rwv` choice printed for the target carries `--project <p>`. Where the target is checked out nowhere, it and each receiving branch move as refs instead, each by compare-and-swap against the tip the landing read: one another verb moved since stops the landing (`target` `moved mid-operation`), and `rwv abort` restores what it moved; a branch the target declares for a member the landing does not move, beyond the target's pin by commits no other lock or remote holds, refuses (`pin` `unpinned`), naming `rwv workweave create <T> --branch <T>` and `rwv lock --commit` there; from the primary, the primary then switches to the target. A declared branch refuses as `target` `no target`. A target that exists nowhere, or one named by a record published on a remote where the local branch of that name takes in from a branch of another name, or neither takes in that remote's branch of the name nor publishes there, refuses as `target` `gone`, listing each branch the feature could be rebound to (never the gone target, nor a branch landing into the feature); the rebind names the sole candidate, and where none qualifies the choice is to declare the branch. Every refusal is reported together, before anything moves, the source's own edits, alignment and lock among them even when there is no target to land into, and with `--retire` what retiring it refuses: the record changed since this workspace last saw it, the target's mode changed since the record was written (`target` `mode changed`), work built on another lineage (`pin` `off lineage`), any change to the target's member entries that `--allow-member-change` does not name (`target` `member changes`), and nothing for a branch whose record lands into this one: once the feature has landed, each such record is rewritten to land into the target the feature landed into, and reported, and that branch's workspace reports `target` `record changed` once, which `rwv update` there accepts. A dependent's own landing refuses as `pin` `off lineage` where the commit its workspace recorded taking in, for a repo it would move, is no longer on the branch it lands into (that branch was rebased since), offering `rwv sync`, which carries only what it holds beyond that commit. Where the target is checked out, its edits are judged in each repo the landing moves: the project repo, each receiving branch's checkout, and each member whose pin the landing changes, which aligning moves; a resumed landing judges them again before it relocks. See `rwv explain land` for every state.

**Member changes.** A landing changes the target's member entries, and its top-level `history`, only where `--allow-member-change` names them. A change is any field of the entry of a member the target lists (`type`, `url`, `role`, `branch`, `history`, `recurse-submodules`) that the feature changed since the merge base to a value the target does not hold, the member's removal, or the pin of a member the landing does not compose that it moves to a commit not containing the target's; a field only the target changed stays the target's and is no change. Where the merge base's `rwv.toml` cannot be read, every difference counts as the feature's, a removal and an unset top-level `history` included. Adding a member is no change, and the other top-level tables (`[integrations]`, `[workweave]`) land as content, unnamed. The refusal lists each changed field with the target's value and the feature's, then the rebind onto each live weave branch whose entries match the feature's and whose pin of a re-pinned member the feature's pin contains, the setter that keeps the target's value here, and last the consent, naming every repo the landing changes. Each named change is reported, with the target's value and the landed one, at the start and again on each `--continue`, and under `--json` in `reports` as `entry-changed` or `entry-removed`. A named backward pin is reported `re-pinned`, and the landing's lock commit records each named re-pin by name. An `owned` or `fork` member whose branch here lacks what this workspace's project has taken in from the target (`rwv sync` left it, or the project was merged without it, and no `rwv member pin` put its pin back) refuses as `target` `not taken in`, naming `rwv sync`, and `--allow-member-change` does not land it. The pin of a member the landing does not compose, a `dependency` or `reference` member's always, is merged three-way, before anything moves: the feature's pin where only the feature changed it, which for a `dependency` or `reference` member the branch it sits on in the target, or for one the feature adds the branch it declares, must reach (`pin` `not on declared branch`, offering a pin at that branch's tip); where both changed it under one declared branch, the pin containing the other (neither: `pin` `unmerged`, offering a pin at the receiving branch's tip where it holds both); where the two sides declare it differently, the pin of the side whose branch the landing keeps, listing the commits the other side's pin added that the kept branch lacks, with the copy. A checkout in the target's workspace of a member the landing drops is pruned once every member has merged; the primary's clone of it stays where it is, named with what it holds that is nowhere else and the command that deletes it.

**The source's lock and its checkouts.** The landing lands the pins the feature's lock commits. An `owned` or `fork` member whose checkout is ahead of its committed pin and holds commits the target's pin lacks is recorded at that checkout instead, printed as `<member>: lock behind the checkout by <n> commits — the landing records <tip> in place of the pin <pin>`, or, for one whose branch was rewritten off its pin, as [`rwv lock`](#rwv-lock) says it, and under `--json` in `reports` as `relocked`; every refusal, every reported member change and the landed lock read that tip. A checkout the target's pin already reaches keeps its committed pin, so a pin put back with `rwv member pin <m> <rev> --commit` lands at `<rev>`, a backward pin `--allow-member-change` names. For an `owned` or `fork` member the feature adds, which the target pins nowhere, a pin put back lands at `<rev>` where the feature's commits had pinned the checkout's commit, or one that contains it, before `rwv member pin` moved the pin off it: its receiving branch fast-forwards to `<rev>` where it lacks it, the checkout is not composed, and a receiving branch that does not fast-forward to it refuses (`pin` `not on declared branch`). Commits in that checkout the feature's lock never pinned are recorded as above, and with them the commits they are built on, the put-back ones included, whether or not another branch or a remote holds them. A `dependency` or `reference` member's committed pin lands whatever its checkout holds, printing nothing; `rwv status` reports that checkout `pin` `ahead`. The consent the `target` `member changes` refusal prints is the landing as typed, its other flags (`--retire`, `--history`, `--target`) kept, with an `--allow-member-change` for each change.

**A member whose checkout is gone.** A member whose checkout is gone from the source refuses as `workweave-drift` where the feature holds a commit of it that has not landed: the pin the feature moved, or, for an `owned` or `fork` member, the tip of the feature's branch. `rwv update` brings the checkout back on that branch. A member the feature holds nothing of lands with its checkout absent.

**A text merge of `rwv.toml` that differs.** The landing checks git's clean text merge of `rwv.toml` as `rwv sync` does: under `merge` before the merge commit, under `linear` on the replayed tip once the replay has finished, and on each dependent it carries along; the stops and their ways on are the same.

**An `rwv.toml` that does not parse.** A merge or rebase of the project repo that merges `rwv.toml` as text without a conflict, into a file that does not parse, stops the landing as `unparseable-project` `mid-operation` before the target moves, its op record kept: mark an `rwv.toml` that parses resolved, then `rwv land --continue`, which commits it in the merge, or makes it part of the replayed tip under `linear`; or `rwv abort`. The target never moves to a tip whose `rwv.toml` does not parse.

**A stop in `rwv.toml`.** `--continue` judges `rwv.toml` as the resolution leaves it against the target's tip the landing read, under the names the landing started with: a change none of them covers refuses as `target` `member changes`, the op still stopped, offering `rwv land --continue --allow-member-change <m>`, which adds the name, and `rwv abort`. Once the replay has finished, the `rwv.toml` it left is judged the same way, whatever settled it, so a target entry a later replayed commit changed lands only once named.

**Receiving branches.** Each `owned` or `fork` member lands on its receiving branch: its branch named after the target when the target is a feature, else the branch the merged entries declare. One that exists nowhere is created at the target's pin (for a member the target does not pin, at the feature's), reported `created`. A member the feature adds whose receiving branch exists is composed onto it as one the target lists is: the branch fast-forwards to the feature's pin where it holds nothing the pin lacks, and otherwise takes the work by the target's `history`. Its checkout in the target's workspace is no alignment of the target's: off the receiving branch there, that branch moves as a ref, and aligning the target's workspace checks it out. Where the landing changes a member's declared branch, the new branch moves as a branch no checkout holds (one checked out anywhere refuses as `checkout`), the target's workspace switches to it, and the commits the target's pin reaches that the new branch lacks are listed with the copy that ports them, again by `rwv land --continue`, and under `--json` as `left_behind`. A member whose declared branch changes and that holds no new work takes the new branch's tip as its pin, merging nothing; its branch here moves there, the tip it leaves kept in a restore point. `rwv abort` deletes a branch the landing created, where it still sits where it was created and another branch reaches it.

**Drift.** A checkout, in this workspace or the target's, whose branch something outside it moved forward still holds the old tip's files and what the VCS records for them (for git, its index entries). Before its edits are judged the landing reads it file by file. A file the move changed whose content and record still hold the old tip's is drift: it is refreshed to the branch's tip and reported, naming each file (`refreshed drift`, and under `--json` as a `reports` entry of kind `refreshed`). What a refresh replaces is the old tip's content, which that tip holds; a return to the old tip recorded for the next commit (for git, staged) made after a refresh by hand cannot be told from drift and is refreshed the same way, so commit such a return first to keep it. Any other difference is an uncommitted edit, refused as `edits` `dirty` and left as it is: a deletion, a file returned to earlier content, a revert recorded for the next commit, a copy and a mode change included, whatever commit already holds their content. A file the move changed that an edit here changed too holds the whole checkout back: nothing in it is refreshed, and the landing refuses as `edits` `moved and edited`, listing such files apart from the checkout's other edits, which get no choice of their own, since a commit there would record the move's reverse; every other verb that judges the checkout's edits names it the same way, a conflicted file is judged `unresolved` first, and where the checkout is in the target's workspace the merge choice is printed with `rwv -C <workspace>`. Something standing where the move puts a path of its own (a directory or an untracked file at a file's name, a link or file where its directory goes) holds it the same way, its one choice the move-aside. Its choices are `rwv doctor --fix --merge-edited-drift <checkout>`, which keeps the working copy and the VCS's record of it as a restore point, points HEAD at the tip the files hold and has the VCS merge every edit onto the branch (for git, `git checkout -m`), refreshing the move's other files and leaving a file it cannot resolve conflicted (`edits` `unresolved`, until it is resolved and marked resolved); and `rwv doctor --fix --set-aside-edited-drift <checkout>`, which points HEAD the same way, has the VCS set the edits to those files aside against the tip they held and checks the branch out, printing the VCS action that merges them back (for git, `git stash apply <set-aside>`). A file the VCS does not compare with what it records (ignored where the move adds it; for git, also marked assume-unchanged or skip-worktree) holds the checkout too; both flags refuse it, since no restore point would keep it, and print the command that has the VCS compare it. Where the VCS refuses either flag, its words are printed and the checkout is left `edits` `set back`, which every verb names and the flag run again finishes. A landing refused before it knows its target reads drift without refreshing it: drift is not listed as an edit, and an edit beside it is listed with `rwv doctor --fix` as its one choice. The landing reads each such checkout again just before writing, and the VCS itself writes the refresh and refuses where a file changed after it was read; then nothing is written there, and the landing refuses as `edits` `drift left in place`, naming why, with landing again as its one choice and the checkout's other edits listed with no choice of their own. A landing that proceeds refreshes the drift of every checkout whose edits it judges; one that refuses refreshes only a checkout whose own edits it refused, so the commit or set-aside offered there cannot carry the old tip's content back. `rwv doctor --fix` reads drift the same way; see [Shared refs and drift](../explanation/joints/shared-refs-drift.md).

| Flag | Effect |
|---|---|
| `--target <T>` | Land into `T` instead of the record's target, for one run. Once `T` lands in the record's target, `rwv sync` carries only the work made since this landing |
| `--allow-member-change <repo>` | Let the landing change the target's entry for this member: any field, its removal, or a backward pin; `projects/<name>` names the target's top-level `history`. Repeat per repo. A name the landing changes nothing for refuses (`inapplicable-flag`). With `--continue`, adds to the names the landing started with |
| `--taken-own <branch>` | What this feature took in of `<branch>` by a one-run `rwv sync --target <branch>`, or landed into it by a one-run `rwv land --target <branch>`, is its own now, and lands as its work; the take is let go. Repeat per branch. A branch it neither took in nor landed into so, or has let go, refuses (`inapplicable-flag`). A branch that has landed by a way rwv did not see is stated to the sync instead: `rwv sync --taken-landed <branch>` |
| `--history linear\|merge\|ff-only` | How a repo holding work its receiving branch lacks lands, for this run, where the target records no `history` for it; a value differing from a recorded one is refused. The target's own move is a fast-forward whatever the setting |
| `--retire` | Without it, a landing run in a workweave ends with one line naming the workweave that remains, where it is, and the two ways it ends: `rwv workweave delete <name>`, or landing with `--retire`. Once the landing is done, remove the workweave and apply the deletion rule to the feature's branches (see `rwv workweave delete`): one that has not landed survives, listed with its reason, and the exit status is `3`. An edit in a member, a commit on no branch, a locked checkout and a member's missing folder are refused with the other refusals before anything moves. Whatever else `rwv workweave delete` would refuse over is named beforehand and does not stop the landing: the landing is done, the workweave is left, with the `rwv workweave delete` line that goes on, and the exit status is `3`. Refuses at the start when the workweave's marker, the project clone's index and its project checkout's link to that clone disagree. From the primary it removes nothing and applies the deletion rule to the feature's branches, which the primary has left for the target; a feature the primary still has checked out stays, listed. When it removes the directory the verb ran in, the last line names the workspace to continue in |
| `--keep <yours\|incoming\|text-merge\|working>` | With `--continue`, where the VCS left regions of `rwv.toml` in conflict: `yours` or `incoming` takes that side's value for every entry in them both sides changed differently, and writes the merge of both sides, marked resolved, what the VCS merged outside the regions standing as it merged it; refused where `rwv.toml` was edited since the stop. Where the check stopped a text merge of `rwv.toml` that differs from the merge of the values, `text-merge` marks that text merge resolved as the VCS made it and writes nothing, `working` marks `rwv.toml` as it stands in the working copy resolved, refused, changing nothing, where it does not read as a manifest, and `yours` or `incoming` refuses; the check's stop stands until one of these two settles it. Typed at any other stop, `text-merge` and `working` refuse. See [Recover from a sync conflict](../how-to/recover-from-sync-conflict.md) |
| `--continue` | Resume after resolving a conflict. Every parameter is read from the op record; `--allow-member-change` adds to its names, and `--target`, `--taken-own`, `--history`, `--retire` and `-j` are refused (`inapplicable-flag`), naming `rwv land --continue` |
| `--allow-conflict-markers <path>` | With `--continue`, accept the conflict-marker lines a file marked resolved holds in this path of a repo, as a file that holds such lines on purpose does; repeat per path. Without it, a file marked resolved that still holds a marker refuses the resume (`conflict-markers-left`), naming the repo, path and line |
| `--abandon-interrupted` | Needs `--continue`. End each write this operation began that a kill or a failed step cut short and that can no longer be finished, because the checkout moved after it: the checkout is left as it stands, what the write held is kept as a restore point (`rwv restore-point list`), and the continue goes on. Without it, such a write refuses the continue (`interrupted-write-moved`), naming this flag and `rwv abort` |
| `--take-as-finished` | Needs `--continue`. Take the branch of each repo whose rebase result no record of the rebase accounts for (its plan edited by hand, its record file deleted, a commit the rebase did not make) as the integration's result, as it stands: the relock pins it, no pin elsewhere is moved by a guess at which commit became which, the operation records the tip it took for that repo, and the rebased restore point of the tip the rebase left outlives the operation. A carry's result is not taken this way. Without it, such a result refuses the continue (`replay-unrecorded`), naming this flag and `rwv abort` |
| `--json` | Structured output: one JSON envelope, whatever `-j` is |
| `-j N`, `--jobs N` | Parallel per-repo steps (default: 1, unlike the other per-repo verbs' `min(nproc, 8)`: each repo's rebase, merge or fast-forward runs that repo's VCS hooks (for git: pre-rebase, post-checkout, post-rewrite and post-merge), which may print to the terminal or prompt on it, so run side by side they would share it) |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

**A target that moved.** A target or receiving branch another verb moved after the landing read it, or a checkout there switched to another branch, stops the landing as `target` `moved mid-operation`, with its op record kept; `rwv abort` restores every ref the landing moved and leaves the others where they stand, then `rwv land` judges the new tips. `--continue` refuses it.

**Exit codes:** `0` when the landing completes; `1` when it refuses or stops (op record kept; `--continue` or `rwv abort`); `3` for a retire that left the workweave or a branch of it.

### `rwv lock`

Record where the member checkouts are as `rwv.lock`'s pins. No network access.

Reads HEAD from each member the run acts on and records its resolved 40-character hex commit SHA in `rwv.lock` (never a tag or branch name, even when a tag points at HEAD), moving a pin **forward only**. Every other pin stays as it was.

- A member with no pin **keeps none**, reported as `pin` `none` with the verbs that give a first pin: `rwv member pin`, `rwv update --remote` (and `rwv member add`, which pins what it clones). An unborn member is the same.
- A pin a person set **stays**, and each run names it with `rwv member pin <m> HEAD --commit`, which pins what is checked out and lets the pin go on with it: one set with `rwv member pin` to another commit than the one checked out, or typed into the lock. So does a pin of which nobody can say whether a person set it, in a clone of the project whose history is cut off. The other members are recorded.
- A lock that does not parse is refused, naming what puts its pins back. One with an entry pinned by a tag or branch name is refused as `unmigrated` `below-floor`, naming rwv 0.27.2's `rwv lock --commit` as the bridge that records each name's commit id.
- A member whose branch was reworded, amended or rebased off its pin takes the new tip. One line says so: `<m>: the lock follows your rewritten branch (it pinned <old>)`, with `; the lock of <project> <branch> still pins <old>` where another live lock does.
- Any other member whose HEAD does not descend from its pin is refused as `pin` `backwards`, with or without `--repo`, before anything is written: the lock follows where something stands in the old commit's place, and asks where nothing does. That is so where the branch is behind the pin, and where its tip is in the target; the refusal then prints the line that brings the pinned commit back (for git: `git merge --ff-only` or `git reset --keep`). It is refused too where the target has the pinned commit, where git no longer knows that the branch once stood there, and where no ref here reaches it. A pin moves backward only by name: `rwv member pin <m> <rev> [--commit]`, which the refusal prints with `HEAD` as the revision where that would succeed, a setter, or a hand edit of the member's `branch` (reported `re-pinned`).
- A member whose `branch` was changed by hand in `rwv.toml` goes to that branch and takes the branch's tip as its pin, as `rwv member set-branch` has it, with or without `--commit`. It is refused where the branch exists nowhere (`name` `no-such-branch`). A pin a person set stays, as below, where the new branch has its commit; where it hasn't, the run refuses, naming the `rwv member set-branch` line that moves both.
- Any other member not where the checked-out branch's record puts it is refused on the `alignment` axis, `rwv update` being the choice that aligns it. A member the record leaves where it was found, with no pin to place it, keeps its pin.
- A member whose pin would move is refused where an operation is stopped in its checkout (`edits` `mid-operation`), and, in a workweave, where something else stands in the checkout's place: a full clone, a checkout of another clone, or a link. The refusal says what stands there and whether the weave's own clone lacks its commit.
- A detached workspace, or a detached project repo, refuses (`alignment` `project detached`): there is no branch to record the pins on.
- Uncommitted changes to tracked files in a member refuse (`edits` `dirty`); use `--dirty` to bypass. Untracked files are fine.
- An operation in progress in this workspace refuses (`op-in-progress`), with or without `--commit`, as every verb that writes does; the operation's `--continue` or `rwv abort` ends it first.

Every member is judged before `rwv.lock` is written, and all refusals are reported together. Under `--commit`, the project repo's other uncommitted changes, untracked files included, stay out of the commit and as they are, named in one line. A text of `rwv.toml` or `rwv.lock` that is marked for commit and that neither the last commit nor the file has is kept as a restore point first.

**Exit codes:** `0` when every member it acts on is recorded, or stands on its pin; `1` when it refuses, writing nothing; `3` when it left a pin whose checkout is at another commit.

A forward move over commits no remote-tracking branch reaches reports them when another project's lock for the member does not pin them: the other project's own `rwv status` then lists the member as `pin` `ahead`, with the fact `pinned-by` naming this project's lock.

On a declared branch, a member whose entry names a branch other live weave branches also declare, and whose checkout holds on it commits only this branch holds (`pin` `unpinned`), is reported in one line: recording them leaves them on the shared branch, where every configuration declaring it carries them, and [`rwv member split-branch <m>`](#rwv-member-split-branch-repo) keeps them on this branch instead. `rwv status` offers the same choice.

| Flag | Effect |
|---|---|
| `--dirty` | Record each member's committed HEAD although it has uncommitted changes to tracked files, leaving those edits out of the lock; the lock then pins a commit that does not hold them, so a clone from it reproduces the members without them |
| `--repo <selector>` | Record only the members matching the selector (exact path, `glob:<pat>` or `re:<pat>`; repeat for union); it only narrows, and moves no pin backward. A selector matching no member refuses (`repo-not-in-manifest`) |
| `--commit` | Commit `rwv.lock` after writing it, together with `rwv.toml` when it is modified or has never been committed. Where `rwv`'s part of a file such as `Cargo.toml` is not the committed one, it is written anew from `rwv.toml` and committed too. Other uncommitted changes in the project repo stay out of the commit and as they are |
| `-m` / `--message <msg>` | The commit message for `--commit`, in place of the generated summary. Without `--commit` it is a usage error (exit 2) |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |
| `--merge-driver <base> <ours> <theirs>` | Plumbing: the command the lock merge driver's config names. git runs it from the project repo with the three files it wrote; no operator runs it. See [The lock merge driver](#the-lock-merge-driver) |

The generated commit message names what the commit holds: `lock: refresh N repo(s)` (followed by the per-repo list) when pins moved, `lock: drop <repo>` (or `drop N repos`) when repos left the manifest, `lock: record rwv.toml` when only `rwv.toml` changed, `lock: record Cargo.toml` when only `rwv`'s part of that file was behind, each joined when several apply, and `lock: no changes` otherwise. `--commit` over a `rwv.toml` that differs from the committed one commits the whole file: it first runs the step of each setter for the entries that changed (a changed declared branch is pinned at its tip and the member switched onto it, a pin that moves backward reported as `re-pinned <old> to <new>, by name` as `rwv member pin` reports it, a branch that exists nowhere refusing with `name` `no-such-branch`; a changed url relinks, or is reported waiting for a fetch as `rwv member set-url` reports it; a hand-added member is given its first pin; a hand-removed member's checkout is kept), then commits every other change as it stands, `[integrations]` and `[workweave]` included, with the files its regeneration rewrites. Every refusal is judged before anything is written. `--commit` prints `Committed rwv.lock` or `Committed rwv.lock, rwv.toml`, or `Lock unchanged, nothing to commit.`

No integration hooks fire. To refresh ecosystem lockfiles (`node_modules`, `.venv`, etc.) after membership changes, run `rwv materialize` (or `rwv activate <project>` when switching the active project).

#### The lock merge driver

`rwv lock --merge-driver <base> <ours> <theirs>` merges `rwv.lock` in a merge rwv does not make (for git: a `git merge`, `git pull`, `git rebase`, `git cherry-pick` or `git revert` run by hand). `rwv init` and `rwv clone` set it up: `rwv.lock merge=rwv-lock` in the project repo's committed `.gitattributes`, and `merge.rwv-lock.driver` in the clone's config, which every workweave of the clone shares. The command it names runs `rwv lock --merge-driver`, git finding `rwv` on `PATH` by name as it finds git-lfs for its filters, and the VCS's own text merge (for git, `git merge-file`) where that did not run.

Pins merge three-way against the merge base's lock: a side that moved a pin wins; both moved alike, that pin; a member one side added takes that side's pin. Both moved under one declared branch, the pin containing the other. The two sides declaring a member differently, the pin of the side whose declared branch the merge keeps, reported on stderr. The declared branches are read from each side's `rwv.toml` at its commit, which git names to the driver only in a merge of two heads (for git, `git merge`, `git pull`); in a rebase, cherry-pick or revert a member the sides moved differently is not decided.

A merge the driver does not settle — a pin diverged under one branch, or a member whose kept branch it cannot name — writes both locks between conflict markers over `<ours>` and exits 3, so git leaves `rwv.lock` conflicted. Where `rwv` is not on `PATH`, or stops before it writes, git merges the text of the lock and marks the lines both sides changed. While `rwv.lock` is conflicted every rwv verb resolved for the project refuses with `edits` `lock unresolved` until you resolve it to the pins you mean and mark it resolved.

rwv's own merges and replays (`rwv pull`, `rwv sync`) do not run the driver: they settle `rwv.lock` themselves and commit their own relock.

A project repo whose attribute line is absent or names another driver (`merge=ours` among them), or whose config does not name the command, is refused with `missing-lock-merge-driver` by every verb that writes the project repo or its lock, before it writes anything; `rwv doctor --fix` sets the driver up, committing only the attribute line. The driver an earlier release wrote, `merge=rwv-ours`, a `merge.rwv-ours.driver` definition or another command in `merge.rwv-lock.driver`, is `unmigrated` / `lock-driver`, refused the same way and migrated by `rwv doctor --migrate`.

### `rwv push [...]`

Publish a weave branch from any workspace: its members' branches, then its record, then the project branch. Default scope: `owned` and `fork` repos (the roles the operator controls), the branch's record and the project branch. `dependency` and `reference` repos are pushed only when `--role` or `--repo` names them, and a selector narrows the push to the repos it names: the project branch and the record go only when `--repo projects/<name>` names the project repo. `push` never writes `rwv.lock`.

**Preconditions** (reported together before anything is pushed):
- **A recorded, named branch** — the weave branch to push (the project repo's checked-out one, or `--branch`) has a record that reads as one value (`target` `unrecorded`, `conflict`, `unreadable`: `rwv branch set-mode`), is not the minted `<project>--<workweave>` name of a workweave made without a branch (`name` `minted`), and is not a detached workspace (`alignment` `project detached`).
- **Committed project state** — `rwv.toml` and `rwv.lock` are tracked and have no uncommitted change, marked to commit or not (`edits` `rwv.toml or rwv.lock uncommitted`, naming `rwv lock --commit`). Push publishes the project repo's last commit and plans from the `rwv.toml` and `rwv.lock` it holds. Other uncommitted files are not part of the push: they are named on one line (`uncommitted files left out of the push`) and the push goes on.
- **Remotes confirmed** — `push` judges each repo on the refs as last fetched, then fetches, pruning, every remote of each repo it would publish to or refuse, the project repo included when its branch or record has something to publish, and judges those repos again on what it fetched. A member whose branch holds nothing its push branch lacks, as last fetched, is not contacted, and a change the remote made to that branch since is reported once `rwv fetch` has seen it; a pin the lock holds that no remote-tracking branch reaches fetches its member before the project branch is withheld. A remote that fetch could not complete, when it is a push target or the url remote a pin is judged by, refuses the push (`push-branch` `unconfirmed`, the cause listed). A remote that moved since the fetch rejects the push, as git's does, and its commits stay.
- **Pins** — each member the push acts on must be on the branch the checked-out branch's record expects (`alignment`), and is judged against the committed `rwv.lock` entry. A member with no pin (`pin` `none`), a pin no ref reaches (`unreachable`), a HEAD behind the pin (`behind`) or diverged from it (`diverged`), or commits beyond the pin that no remote-tracking branch and no live lock reaches (`unpinned`, listing them) refuses, with the choice that clears it. Commits beyond the pin that are pushed or pinned by another project's live lock (`ahead`, the fact `pinned-by` naming the lock) are reported and the push goes on.
- **Merges** — for each merge in the range the project branch publishes, a member whose pins both parents changed to different commits under one declared branch must be pinned at the pushed tip at a commit containing both (`pin` `unmerged`, naming the merge), unless the tip declares the member elsewhere or a commit in the range at or after the merge, the merge's own included, records re-pinning it backward by name to a commit that does not reach the pin the merge left behind (`pin` `waived`, listing the merge, the re-pin and the verb that made it). The record is the `Rwv-Repin` trailer rwv's by-name verbs write on their lock commits ([formats](./formats.md#re-pins-by-name-in-lock-commits)): a commit made with git, a raw merge whose lock conflict was settled by hand included, carries none and waives nothing, and a trailer whose pins disagree with what its commit's lock changed waives nothing and is listed. The refusal offers the merge for that member and `rwv member pin <m> <rev> --commit`, the by-name re-pin that waives it. A member the parents declare differently is listed, not refused.
- **Where each branch publishes** — every branch goes to its push target, found in git's order: the branch's `pushRemote`, `remote.pushDefault`, the remote the branch takes in from, and last the repo's url remote (a member's, the remote that has its `url`; the project repo's, the one it was created with, else its only remote). A branch with none has no push target, and one that takes in from a branch of another name has a foreign upstream; either refuses as `push-branch` (`no push target`, `foreign upstream`) with the choice to record the url it pushes to (`rwv member set-url`, which takes `projects/<name>` for the project repo), and so does a branch that has diverged from its push branch while holding commits of its own (`push-branch` `diverged`, the commits listed), unless `--overwrite` names its repo.

Two states complete instead of refusing, and `push` prints each under its repo and leaves the repo unpushed. A branch behind its push branch is `push-branch` `behind`, with the choice to take it in (`rwv update --remote --repo <m>`). A branch whose upstream the remote deleted is `push-branch` `gone`, listing the commits only it holds, and is pushed only when `--repo` names the repo. A branch pushed with no upstream takes in from its push branch afterwards. A feature's member branch is pushed when it holds commits the target's pin for the member lacks (the pin in the target's lock at its tip, the newer of the target and its own upstream; a target diverged from its upstream refuses as `push-branch` `diverged`); otherwise the push publishes the branches the tip declares and every branch a commit in the pushed range declares. Such a branch diverged from its push branch while holding unpushed commits refuses as `push-branch` `diverged`, naming the branch.

**Order.** The members' branches, then the record, then the project branch. Each branch publishes the commit the push judged: a branch that moves while the push runs keeps its new commits for the next push. After the members are pushed the project branch is withheld (`publish` `withheld`) while a pin its lock holds is not reached as it must be: by a remote-tracking branch of the url remote or the push target for a feature's `owned` and `fork` members (where such a member's branch holds nothing beyond the target's pin, the push leaves it alone and the refusal offers `rwv push --branch <target>`), by the push branch of the declared branch for a declared branch's, and by a remote-tracking branch of the url remote for a `dependency` or `reference` member. A pin whose member is not materialized here is `pin` `unreachable`. A lock with no entry for a member the push does not act on is `publish` `no pin`. A project push the remote rejects is `publish` `withheld`; the members' branches that were pushed are published. Only the pushed lock's pins must be reached: an older project commit of the range may pin a commit that no remote has, which shows when somebody checks that commit out elsewhere, and a branch pushed under any name holds such a commit.

The record is published as one commit on the push target's records branch as last fetched: the branch's own entry, and the entries this machine has dropped; no other local entry, and never a conflicted or unreadable one. A remote that moved meanwhile is fetched and the commit rebuilt. A remote that refuses its records branch does not stop the push: the project branch is published without its record there, and the rejection is reported as a fact (`publish` `records rejected`, the remote's answer listed), saying that another machine opening the branch is asked once how to treat it (`target` `unrecorded`: `rwv fetch`, or `rwv branch set-mode`). The push exits 0.

A tag goes with a branch only where the repo is set to send tags along (git: `push.followTags`). The push names each tag it published, `--dry-run` names them beforehand, and `--json` lists them as `tags`.

| Flag | Effect |
|---|---|
| `--role` / `--repo` | Select the repos the push acts on; `projects/<name>` names the project repo. A `dependency` or `reference` repo is pushed only when one names it |
| `--branch <W>` | Push weave branch `W` instead of the checked-out one, judging each member by `W`'s record, lock and branches |
| `--overwrite <repo>[=<id>]` | Replace this repo's diverged push branch, where the local branch once held the commit it is at: its remote tip is kept as a restore point (where a `rebased` restore point of rwv's own rebase already holds it, that one serves, and it is dropped once the push lands), the replacement is leased to that tip, and it is refused (`pin` `would be unreachable`) while a live lock pins a commit that, once replaced, no remote-tracking branch of the repo reaches (for a published project branch's lock) or nothing reaches (for a local one). The lock of the project branch this push replaces, by a fast-forward or by its own `--overwrite`, is exempt. Never a branch some weave branch declares, nor a declared-mode project branch (`protected`). A commit the local branch never stood at or above, by its log here and the restore points of its rebases, refuses (`push-branch` `foreign tip`), each commit listed with its author; what `rwv abort` took back does not count as stood at; `<repo>=<id>`, 7 digits of the id or more, replaces it while the push branch is at that commit. The output names what was replaced and the restore point that holds it. Repeat per repo; the project repo is `projects/<name>`. A refused push that offers the republish prints it as one line naming every repo that needs it, with the `--overwrite`, `--branch`, `--role` and `--repo` flags the refused run was given. A path that holds `=` is named only as `<repo>=<id>` |
| `-j N`, `--jobs N` | Parallel fetch and push (up to N concurrent for member repos; project repo always last and serial). Default: 1, because every push authenticates and runs the repo's pre-push hook: concurrent pushes would contend for one terminal's credential prompts and run those hooks side by side. The default push set is already narrowed to writable roles, so there is less to parallelize than in a fetch |
| `--json` | Structured output: one JSON envelope, whatever `-j` is |
| `--dry-run` | Print the push plan without pushing. It runs the pruning fetch the push runs, of the same repos, so its verdict on each repo it would publish is the push's: a refusal the push would make is refused, and a remote the fetch cannot complete refuses as `push-branch` `unconfirmed`. Repos it would not publish are not contacted. Nothing is written but what a fetch writes |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

`--json` emits the envelope `{"$schema": "...", "outcomes": [...], "refused": [...], "reported": [...]}`, `reported` holding the repos judged and left unpushed and the merges a re-pin by name waived. Member-repo records use `kind` `pushed`, `skipped`, or `failed`; the branch's record follows as `records-published` or `records-rejected`; the project-repo record (always last) uses `kind` `project-repo-pushed` or `project-repo-failed`. When a member's push is rejected, the project repo is withheld: `refused` lists each such member as `publish` `withheld`; a rejected project push is listed the same way. See [JSON envelope convention](#--json-envelope-convention).

See [push a cross-repo feature](../how-to/push-cross-repo-feature.md).

### `rwv abort [--leave-target] [--discard-unreadable-record] [--json]`

Roll the operation in progress back to its starting states in every workspace the op touched (`sync`, `land`, `pull` and `update --remote` with `--merge-upstream` or `--reset-to-upstream`, `cherry-pick`, and `adopt`, each of which leaves an operation record when it stops): one per ref the op may move, a landing's target's filed apart from its source's, since the checkouts of one repo in both workspaces share its refs. A checkout's starting state names the branch it was on, so a checkout the op switched is switched back before anything is reset, and no other branch is reset; a branch a landing moved without a checkout is put back afterwards, by compare-and-swap against the tip it holds. Run it from either workspace of the op: the verdict for each repo is the same, and op-state is cleared in both. Lines for the workspace abort runs in carry no prefix; lines for the op's other workspace are labeled with its side, `[target] <repo>` or `[source] <repo>`. A repo is named by its workspace-relative path, or `projects/<name>` for the project repo.

Abort never discards a commit or an edit without keeping it first, and does not ask who made it. Before it resets a branch, its tip, where it holds a commit that neither the starting state nor another branch or remote-tracking branch reaches, is kept in the branch's one slot, `<branch>/aborted`. A checkout stopped in a rebase, merge or copy the operation itself started is canceled as the VCS's own abort would, its working copy (your conflict resolutions included), or with no edits the commits the stopped operation made, kept first in the checkout's one slot, `<branch>/aborted-working-copy`, from whichever workspace abort runs in. A commit or amend made at that stop belongs to the stop, as it does to the VCS's own abort of that stop (git: `git rebase --abort`): abort keeps it in the branch's slot and moves the branch back. A rebase, merge or copy the operation did not start is never canceled: that checkout is left stopped, as it stands, and where that stop stands on a tip the operation wrote, so the checkout cannot be put back while it stands, abort refuses whole, naming it. So is a checkout whose tip moved after the operation finished with it, or by anything else, while no stop of the operation stands there: abort names it and leaves it where it is. Uncommitted edits a reset discards, in either workspace, go in the same slot. The next abort that keeps something in a slot overwrites it; what it held is then in the VCS's own history of that slot until that expires, which the slot's history shows. Each repo abort keeps something for has a line naming the slots and the command that shows what they hold that neither the starting state nor any branch or remote-tracking branch reaches; where a working copy's edits were kept, a second line gives the `rwv restore-point restore` command that brings them back. A `rebased` restore point the operation made that still holds a commit no branch reaches once abort has restored is named on a line of its own, with the command that shows it.

Abort reads the members it restores from each workspace's working `rwv.toml`. Where one does not parse or is missing, it reads the one at the checked-out commit while that project repo is stopped in a VCS operation, else the one at the operation's starting state in that workspace, the same for the source and a landing's target and from whichever workspace abort runs in. Where neither reads, abort says so, names no member there, and puts back what it can find. Every member the operation recorded moving is restored whichever file lists it.

Abort plans every write it would make, on both sides, before it makes any. Where something blocks the plan (a branch gone or checked out elsewhere, a rebase, merge or copy the operation did not start stopped on a tip it wrote, a branch the landing moved in its target that something else moved since, a commit the landing wrote in its target that a lock other than the two abort puts back pins and that restoring the target would leave reached by no branch or restore point, something it cannot read) it refuses whole as `foreign-tip`: nothing of either side is restored, the op record is kept and `--continue` stays open. The refusal names each obstacle with what clears it, then the command that ends the operation once each is cleared. Once abort has begun, `--continue` refuses the op; a write that no longer finds what the plan judged (something moved between the plan and the write) stops there, what was already restored stays, nothing after it is done, and `rwv abort` run again completes the rest.

| Flag | Effect |
|---|---|
| `--leave-target` | End a landing whose target something else moved since (another landing built on it, a commit on its project branch or on a member branch the landing moved, a deletion, a checkout abort may not move): the source is restored and the whole target left as it stands, each tip the landing wrote there first kept as a restore point where no branch reaches it, the target's starting states dropped. Refused, before anything moves, where abort can restore the target, for an operation that is not a landing, and where the source's own restore is blocked (the refusal names it). The target is given up (its starting states dropped, the landing's lease and claim released) only after every step on the source side ran as planned; where one did not, nothing of the target is given up and the printed `rwv abort --leave-target` still ends the landing. |
| `--json` | One JSON envelope on stdout, `{ "$schema": "...", "how": "restored" \| "left-target" \| "discarded-unreadable-record", "operation": { "id", "verb", "project", "workspace" } }`, with `operation` absent where the record could not be read; the per-repo lines go to stderr. A refusal prints no envelope. See `rwv explain abort` |
| `--discard-unreadable-record` | End the operation whose record this rwv cannot read ([`unreadable-op-record`](./doctor-findings.md#unreadable-op-record)), run in the workspace holding the record or in one the operation leases: remove the record, the leases it holds on other workspaces and its landing claims. Nothing is moved back and no ref is reset, since only the record says which tips are the operation's. A write of the operation that was cut short in a checkout is ended with it, the checkout left as it stands and what it held kept as a restore point. It lists each repo left stopped in a VCS operation and each starting state and restore point the repos hold. Refused where the record reads (`inapplicable-flag`), and with `--leave-target`. |
| `--abandon-interrupted` | End each write this operation began that a kill or a failed step cut short and that can no longer be finished, because the checkout moved after it: that checkout is left as it stands, what the write held is kept as a restore point (`rwv restore-point list`), and everything else is restored. Without it, abort restores every other checkout, keeps the operation record, and refuses (`interrupted-write-moved`) naming the checkout and this flag. Refused with `--discard-unreadable-record`. |

A dependent's branch the op carried along and moved is put back like any other branch the op moved, its tip kept first in its slot where nothing else reaches it; one gone or checked out outside the op's workspaces refuses the whole abort before anything is put back (`foreign-tip`), naming what to do first.

Refuses as `no-op-recorded` if no operation is in progress, and as `op-in-progress`, changing nothing, while a process still runs the operation, naming the verb, the workspace and the process; `--continue` refuses the same way. An op record this rwv does not read whole, whatever failed in it or whichever record schema wrote it, is refused by every verb that reads it as `unreadable-op-record`, plain `rwv abort` included, naming `rwv abort --discard-unreadable-record`; `rwv status` and `rwv doctor` report it and run.

**Exit codes:**
- `0` — all repositories restored cleanly to their starting states and the op record removed.
- `1` — a refusal (`no-op-recorded` with nothing in progress; `unreadable-op-record`; `op-in-progress`; `abort-in-its-workspace`; or `foreign-tip`, whenever the plan is blocked or a write finds a repo moved since the plan, `--leave-target` given or not), or a restore that stopped at a write that failed (`abort completed with failures`: what was restored stays, the op record is retained so `rwv abort` can be retried).

### `rwv restore-point`

List, show, restore, drop or prune the restore points rwv keeps. There is no `rwv backup`: that verb is `rwv restore-point`. A **restore point** is a ref an rwv verb makes before any step that would leave a commit or an uncommitted edit unpreserved: `rwv workweave delete --discard-unlanded` and `--discard-uncommitted`, and `rwv branch delete --discard-unlanded`, make one first, `rwv abort` keeps the tip it resets a branch from and the working copy it discards in one slot per branch and per checkout (`<branch>/aborted`, `<branch>/aborted-working-copy`), which the next abort overwrites, and `rwv doctor --fix` turns a starting state no operation owns any more into one. A restore point of edits holds the whole state of the checkout: every file, untracked ones included and ignored ones not, and every version recorded for the next commit, conflicts and intent-to-add entries included. A restore point is named `<branch>/<id>`, `<branch>` being the branch it backs up (`HEAD` for a detached HEAD), and stays until it is dropped. Each subcommand acts on the repos of the active project, its project repo (`projects/<name>`) and its members, and takes `--project <name>` to act on another project's (does not change `.rwv-active`). `drop` and `prune` refuse while an operation is in progress; `list` does not.

### `rwv restore-point list [--json]`

List each repo's restore points, one line each: the name, the commit it holds, its mark where it has one (`[rebased]`, `[superseded]`, and `[aborted]` or `[aborted-working-copy]` for abort's slots), and `[redundant]` where a branch or remote-tracking branch reaches everything it holds. Under each, the commits no branch reaches, newest first (20 at most in text; `--json` carries them all). A repo with no restore point is left out. The repos are the project repo and the members `rwv.toml` declares; while a merge or replay has left `rwv.toml` unmerged, the members its checked-out commit declares. Reads refs as last fetched and contacts no remote.

`--json` emits the envelope `{"$schema": "...", "repos": [...]}`. Each repo record has `path` (as `rwv restore-point drop` names the repo) and `restore_points`; each restore point has `name`, `tip`, `mark` (`rebased`, `superseded`, `set-aside`, `kept-before-restore`, `aborted` or `aborted-working-copy`, absent otherwise), `redundant` and `held` (`sha`, `short`, `subject`). See [JSON envelope convention](#--json-envelope-convention).

`--project <name>` acts on that project instead of the active one.

### `rwv restore-point show <repo> <name>... [--history]`

### `rwv restore-point show <repo> <name> [--next-commit | --carried] -- <path>`

Without a path, list the paths restore point `<name>` holds that differ from what stands in this workspace's checkout of `<repo>`, each with how: the file differs, the next-commit version differs, both, absent here, or absent in the restore point; then the commits it holds that no branch reaches, newest first, each by its short id and summary. Several names are shown one after another, each under its name. With a path, of one restore point only, (relative to the repo's top), print one version of it as this checkout would write it: the file, the version recorded for the next commit with `--next-commit`, or a carry's planned result with `--carried` (a carry's restore point only). A restore point holding the path as absent says so and prints nothing. Writes nothing.

With `--history`, list instead each value the restore point's slot has held, newest first: its commit, when the store took it, and the verb that wrote it. A slot such as an abort's `<branch>/aborted` holds one value and the next abort replaces it; the history is how an earlier one is found, for as long as the VCS keeps it. With `--json`, the values are the `history` of each restore point, and `paths` and `held` are empty. `--history` takes no path, `--next-commit` or `--carried`.

### `rwv restore-point restore <repo> <name> [--next-commit] [--merge] [--resolve] [-- <paths>...]`

### `rwv restore-point restore <repo> <name> --whole`

Put back versions restore point `<name>` holds in this workspace's checkout of `<repo>`. What stands is kept as a new restore point (`kept-before-restore`), which it names, in the same change that puts the versions back: all of it is done, or none. Where nothing differs, nothing is written and no restore point is made. Without `--next-commit` it writes each file and leaves the next-commit record alone; with it, the next-commit versions, leaving the files. Without paths, every path whose version the restore point holds and that differs, and every tracked path the restore point holds as absent; never a file the restore point knows nothing about. Paths are read from the repo's top wherever you stand: a file, or a folder (`dir`, `.`) for what that covers in it. A name that neither the restore point nor the repo has refuses, exit 1, before anything is kept or written; one where nothing differs is said to have nothing to restore. `--merge` merges each version onto what stands, with the commit the restore point's files stood on as the base, and leaves a conflict as a conflict.

A path that is edited while the restore runs is read again, so the edit is in the restore point too; edited once more, the restore is refused with nothing written, and names the line to type again. A file or folder that stands where a file comes back goes, kept in the restore point, and so does an edit the VCS is told not to look at (for git, `assume-unchanged`); a folder with ignored files in it refuses. An ignored file is written only where a path names it, and is then kept in the restore point first; where no path names it, in `--whole` and `--merge` too, and the restore point holds it with another text, it is left and named with the line that names it (`rwv restore-point restore <repo> <name> -- <path>`), and everything else comes back. An ignored file that the restore point does not have stays. A submodule whose commit differs, and a file in whose place a repository stands, are left and named. A restore that leaves a path, for any of these reasons, ends with exit 3 after the rest is written. So is a file the VCS is told to leave out of the checkout where one stands all the same, unless the restore names it or takes a set-aside back; then it is refused, as is one where nothing stands, with the line that prints what the restore point has there and, where nothing stands, the command of the VCS that puts it there. A path recorded for the next commit without its content (for git, `git add -N`), a submodule where the restore point has a file, and a file whose contents in the restore point a partial clone never got are refused by name. A path that stands conflicted is refused unless named with `--resolve` (a merge restores it only once it is resolved). Refused while an operation of the VCS's own is stopped in the checkout, or one of rwv's is cut short there.

`--whole` puts back every file and next-commit version, removes every next-commit entry the restore point lacks, and stands the checkout detached at the commit its files stood on, as the VCS's own switch to that commit does (for git, `git switch --detach`): a file committed since goes, unless you edited it, and the hook that such a switch starts runs. A file the restore point holds as recorded for the next commit without its content (for git, `git add -N`) comes back without that record, and the output names the command that makes it again. A restore point taken on a branch leaves the checkout set back from that branch, which `rwv status` reports; one taken detached leaves a plain detached checkout. `--whole` of the restore point a cut-short or stopped operation keeps is the way to walk away from it, in any of its states. While a stop that waits stands, `--whole` of another restore point is refused.

Taking back edits set aside (a `set-aside` restore point) without paths, where the restore leaves no path and the restore point holds nothing in the other version still to take back, renames it `set-aside-taken-back`, and the restore prints its new name. The restore point stays, and since its edits are back in the checkout it is no longer the only home of versions rwv kept for you: `rwv restore-point drop` takes it without `--dropping-kept-versions`. A take-back that leaves a path or names paths keeps the `set-aside` name.

A restore killed part-way is ended by the next command that writes there, which says so: it is carried out whole, or taken back whole. One that rwv 0.28 or earlier was killed in reads as cut short; `rwv doctor --fix --abandon-interrupted` ends that, and keeps what stands as a restore point.

`--json` prints one envelope once the restore is done: the `restore_point` it put back, the `kept` restore point that holds what stood before (absent where nothing was to be written), the paths it `wrote`, the paths it `left` with why, and the commit a `--whole` restore stands `detached_at`.

`--project <name>` acts on that project instead of the active one.

### `rwv restore-point drop <repo> <name>...`

### `rwv restore-point drop <repo> --all`

Drop the named restore points of one repo, or with `--all` every restore point of that repo, printing each tip as it goes. A bare `rwv restore-point drop <repo>` names neither and is a usage error that drops nothing; `--all` with names is one too. `<repo>` is the workspace-relative path of a member, or `projects/<name>` for the project repo; no form drops across repos. A name `rwv restore-point list` does not show is reported and skipped, so a drop interrupted partway is finished by running it again.

Refused, dropping nothing, for a restore point a checkout's cut-short or stopped operation names: the refusal names the checkout and the step that frees it. A restore point that is the only home of versions rwv kept for you (edits set aside, a carry's kept versions) drops only under `--dropping-kept-versions`.

Refused under the **pin rule** (`pin` `would be unreachable`) when it would leave a commit some project's live lock pins reached by no branch, remote-tracking branch or restore point. A pin is live in every project of the weave, not only the active one: it is the commit a member's pin names in the `rwv.lock` at the tip of any local or remote-tracking branch of any project's repo. The refusal names the commits and the locks, and nothing is dropped. Dropping a restore point that holds commits nothing else reaches loses them; the drop prints what it dropped, and that is the whole record.

`--project <name>` acts on that project instead of the active one.

### `rwv restore-point prune`

Fetch every remote of every repo of the project with pruning, then drop each restore point a branch or remote-tracking branch reaches in full (`[redundant]` in the list), abort's slots among them. A remote that cannot be fetched is named and its remote-tracking branches are not counted, so a restore point is dropped only on what a confirmed fetch or a local branch vouches for. Obeys the pin rule as `drop` does. Prints `nothing to prune` when no restore point is redundant. A restore point holding commits no branch reaches is never pruned; only `drop` removes it. Nor is a restore point a checkout's operation names, or one that is the only home of versions rwv kept for you: each is listed as kept, with why.

`--project <name>` acts on that project instead of the active one.

### `rwv doctor [...]`

Convention and health audit across clones, `rwv.toml`, `rwv.lock`, workweaves, op record leases, git attributes/merge drivers, and enabled integrations.

A repo whose alignment or pin `rwv doctor` cannot read is an error of the run: it is printed as an error naming the checkout and the cause, after every finding the run did establish, and the run exits non-zero. It is never read as no finding.

| Flag | Effect |
|---|---|
| `--locked` | Zero exit iff every repo tip matches its lock entry; for scripts and CI |
| `--fix` | Repair every finding whose `rwv explain <kind>` page, and entry in [Doctor findings](./doctor-findings.md), marks it **Auto-fixable**. Never touches live changes marked for commit or live edits. Idempotent. |
| `--json` | Emits envelope `{"$schema": "...", "violations": [...], "issues": [...], "advisories": [...], "plugins": [...]}`: rwv's own findings on `violations`, integration findings on `issues` |
| `--all` | Scan all projects and run weave-wide checks (orphan detection, cross-project pins, etc.). By default only the active project is checked, in the workspace doctor runs in: a workweave reads itself; the primary reads itself and, of each of the project's workweaves, only what it records of it (its registry entry, its marker, its operation record), never the contents of its checkouts. `--all` also reports the integration findings of the primary and of every workweave. In a workweave `--all` reads the weave from the primary, so `--fix --all` refuses there and names the run for each |
| `--abandon-lost-pins <checkout>` | Repeatable; refused without `--fix`. With it, relink the workweave checkout at that path, whose link dangles and whose pinned revision and branch are in no clone onto the workweave's branch created at the canonical clone's HEAD, keeping every file: the pinned commits are given up, and their changes stand as edits. Each `dangling-link-unfetched` finding prints the line with its checkout, and a path that is no workweave checkout of the run refuses. Without this flag, `--fix` reports the checkout |
| `--merge-edited-drift <checkout>` | Repeatable; refused without `--fix`. With it, in the checkout of this workspace at that path, if its branch moved under it and it holds files both that move and an edit here changed, or something standing where the move puts a path (`edits` `moved and edited`), keep the working copy and the VCS's record of it as a restore point and print its id, point HEAD at the tip the files hold, and have the VCS merge every edit onto the branch (for git, `git checkout -m <branch>`), refreshing the move's other files. A change recorded for the next commit refuses the flag first, writing nothing. A file the merge does not resolve is left conflicted, refused as `edits` `unresolved` until resolved; any end short of a clean merge names the restore point with the commands that show the edits as they stood and put them back, and where the VCS kept the edits in a record of its own every checkout of the clone shares (for git from 2.55, a stash entry, on a conflict), the report names it and prints the command that drops it; a file declared derived takes the moved tip's content, its edit kept in the restore point. A file the VCS does not compare (ignored; for git, also marked assume-unchanged or skip-worktree) or something in the way of the move refuses the flag with the command or move-aside that clears it. Where the VCS refuses, its words are printed and the checkout is left `edits` `set back`, which the flag run again finishes. Another workspace's checkout is refused with its `rwv -C <workspace>` line. Without this flag, `--fix` writes nothing to such a checkout and refuses it; each finding prints the line with its checkout; a checkout of the run that holds no such file is already resolved, and the flag says so and succeeds; a path that is no checkout of the run refuses as `inapplicable-flag` |
| `--set-aside-edited-drift <checkout>` | Repeatable; refused without `--fix`. With it, in the checkout at that path, which `--merge-edited-drift` would merge, point HEAD at the tip the files hold, have the VCS set the listed files' edits aside (for git, `git stash push` of those files, a stash based on that tip), and check the branch out, so each file holds the moved tip's content and the move's other files are refreshed. The report prints the command that merges the edits back onto the moved tip (for git, `git stash apply <set-aside>`). Refused where `--merge-edited-drift` is, and for a checkout both flags name; an entry only intended for adding that the VCS's set-aside refuses leaves the checkout `edits` `set back` |
| `--take-files-as-edits <checkout>` | Repeatable; refused without `--fix`. With it, in the checkout of this workspace at that path, on a branch that differs from its HEAD and whose VCS holds no record of where it last stood (`edits` `drift left in place`), record that its files stand on the branch's tip, so every difference reads as an edit from then on; nothing is written to the files. Use it where none of the differences is the move of the branch under the checkout reversed, since a difference that is would then read as an edit and could be committed. Each such checkout prints the line with its path, and a path that is no checkout of the run refuses. Without this flag, `--fix` writes nothing to such a checkout and names it |
| `--abandon-interrupted` | Refused without `--fix`. With it, end each write of rwv's own that a kill or a failed step cut short in a checkout of this workspace and that can no longer be finished, because the checkout or its branch moved after it or no workspace holds the record of its operation any more: the checkout is left as it stands, everything it holds is kept as a restore point first (`rwv restore-point list`), and the interruption is removed, so the run goes on to read the checkout afresh. Nothing is lost: what the write left and what was done after it are both in the checkout and in the restore point. Without this flag, `--fix` finishes each interrupted write it can and names the rest with this flag |
| `--drop-unknown-keys` | Refused without `--fix`. With it, remove each key the project's `rwv.toml` holds that this rwv does not take, keeping the checkout as a restore point first and committing only that removal. A key it does not take may be one a newer rwv wrote, so removing it discards what it said. Without this flag, `--fix` leaves every such key where it stands and names it |
| `--drop-unrecognized-refs` | Refused without `--fix`. With it, remove each ref below `refs/rwv/` this rwv did not file ([`unrecognized-starting-state-ref`](./doctor-findings.md#unrecognized-starting-state-ref)), keeping the commit it points at as a restore point where no branch reaches it. A ref this rwv did not file may be one a newer rwv filed, so removing it discards what it recorded. Without this flag, `--fix` leaves every such ref where it stands and names it |
| `--release-unreadable-claims <path>` | Repeatable; refused without `--fix`. With it, release the landing claim or takeover guard at that path this run reports as [`claim-unreadable`](./doctor-findings.md#claim-unreadable) and that still holds what it held when reported: a landing of another rwv release that holds one loses its claim. Each finding prints the line with its path, and a path that is none of them refuses. Without this flag, `--fix` reports them |
| `--release-unreachable-claims <path>` | Repeatable; refused without `--fix`. With it, release the fetch, workweave-index or owned-digest claim file at that path this run reports as [`claim-holder-unreachable`](./doctor-findings.md#claim-holder-unreachable), or the checkout hold at that path it reports as [`checkout-busy`](./doctor-findings.md#checkout-busy) `other-host`: a claim on a filesystem with no file locks whose holder is on a host this one cannot reach, and that loses its claim if it still runs. A released checkout write then reads as [`checkout-interrupted`](./doctor-findings.md#checkout-interrupted). Each finding prints the line with its path, and a claim file that is none of them refuses. Without this flag, `--fix` reports them. The refusal a fetch, pull or workweave edit prints for such a claim names this command |
| `--forget-gone-workspace <dir>` | Refused without `--fix`. With it, first release what the workspace at `<dir>`, gone for good, holds in the weave: every registration of a checkout under it, with an operation stopped in it too and what only it holds in a restore point first, the lease each workspace holds for an operation it owns, and the landing claims it owns; then run the fix. Refused for a path that is there, and for one at or under which an index records a workweave, naming each with its `rwv workweave delete`, which releases what a gone workweave holds. Refused, before it releases anything, over a registration that is locked, does not read, or has commits of a submodule that nothing else has. A path nothing is registered, leased or claimed under releases nothing, and the run says so. Without it, `--fix` keeps all of them, and every starting state no readable record claims, while the workspace cannot be read: [`unreadable-holder`](./doctor-findings.md#unreadable-holder) prints this line |
| `--release-unreadable-claims-on <TARGET>` | Refused without `--fix`, and with `--all`. With it, release the landing claim and takeover guards on this target branch of the project (`--project`, else the active project) that this run reports as [`claim-unreadable`](./doctor-findings.md#claim-unreadable) and that still hold what they held when reported, and no other claim: a landing of another rwv release that holds one loses its claim. The refusal a landing prints names this command. A target none of the reported claims is on refuses. It names one target, not a path, and may be combined with `--release-unreadable-claims <path>` |
| `--kind <kind>` | Filter the report to the named finding kind (repeatable; text and `--json` both). Kind names are the wire spellings `--json` emits, for `violations` and `issues` alike (e.g. `alignment`, `orphaned-starting-state`, `tool-missing`); a filter naming only `violations` kinds excludes every integration issue. An unknown name refuses (`unknown-finding-kind`), listing the valid set. Kinds whose classes normally collapse to a per-class count line render itemized under the filter — this is the drill-down. With `--fix`, only findings of the named kinds are repaired. The exit code reflects the filtered view, text and `--json` alike: non-zero on any finding in the view, warnings included, so `rwv doctor --kind tool-missing` (or `--json --kind tool-missing`) fails a CI job on a missing tool |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |
| `--migrate` | Migrate state an earlier release wrote, in every project and every workweave of the weave, run from the primary or from inside any workweave: the [`unmigrated`](./doctor-findings.md#unmigrated) findings, which `--fix` never repairs. Prints one `[migrated]` line per site and exits `0` only when nothing remains; a second run does nothing. Refuses, writing nothing, with every other flag, with `-w`, and where state older than this release migrates stands, naming the release that does. See [Migrations](./migrations.md) |
| `--end-where-it-stands <id>` | End the cut-short run whose entry has this id, with everything where it stands, where it can go neither on nor back or its record cannot be read. Every command that writes refuses while one stands, and prints this line with its id. Writes nothing but the end of that run, and prints each thing it left, what git still has locked, what was moved aside, what never ran and where the run's text is kept; exit `3`. A run that goes on or back after all is ended that way, exit `0`. Takes no other flag and no `-w`; a command that writes does not end other runs first. See [Release a hold nothing can end](../how-to/release-a-hold-nothing-can-end.md) |

A value naming a checkout already in the state its flag produces (a checkout already
relinked, recorded, resolved, or whose hold is released) succeeds with `<path>: already
<state>; nothing to do`, so a run killed part way is finished by running the same command
again; a value naming nothing the run covers refuses. A released claim file leaves no
trace, so `--release-unreadable-claims`, `--release-unreadable-claims-on` and a claim-file
value of `--release-unreachable-claims` keep the refusal.

Without `--kind`, the exit code is non-zero when any finding is an error, and a warning leaves it at `0` — text and `--json` alike. `--fix` exits non-zero when a repair it attempted failed or refused, or an error finding remains.

See [Doctor findings](./doctor-findings.md) for the complete catalog of wire `--kind` / `sub_kind` tokens, their severities (`error` vs `warning`), and their `--fix` dispositions.

### `rwv member`

Add a repo to the active project, remove one, or change how the manifest lists one. Each subcommand below is an authoring verb: it edits `rwv.toml`, regenerates the integration-managed workspace files, and runs the integration install hooks (at primary; inside a workweave a `member` verb runs no hooks). Each takes `--project <name>` to operate on that project instead of the active one (does not change `.rwv-active`) and `--no-materialize` to skip the install hooks (regeneration still runs, and `rwv materialize` runs the hooks later).

### `rwv member add <url> [...]`

Clone a repo (if not present), register it in the target project's `rwv.toml`, settle write permissions for the role, regenerate integration-managed workspace files, and run integration install hooks. It then commits the entry, the regenerated files and `rwv.lock` in one commit, with the member's **first pin** in the lock: the commit it cloned. With `--adopt`, the pin is the clone's HEAD where HEAD sits on the declared branch (a commit only the clone has included) or that branch's upstream reaches it; a clone on a detached `HEAD` that no branch reaches, and a repo `--new` made with no commits, have none, reported as `pin` `none` with the verbs that give one. If the repo entry was already added to `rwv.toml` by hand, `rwv member add` converges the on-disk clone, permissions, and integration files to match, and gives the member the pin it lacks in a commit that carries the entry. The add refuses before it changes anything when the project directory is not a repository. The clone, a workweave's checkout of it, the entry, the pin and the files are written together or not at all, and the commit follows once the hooks have run; if it's killed in the middle, the next `rwv` command that writes there finishes it and says so, and if it's killed later, before the commit, the next `rwv` command names the line to run, the same command again. If it's killed while it clones, nothing stands in the member's place. Uncommitted changes to other tracked files of the project repo, marked to commit or not, stay out of the commit and as they are, named in one line.

The positional argument has one spelling per meaning:

- **A URL** (`https://…`, `git@…`, `file://` for a local remote) or **registry shorthand** (`github/owner/repo`) clones from that remote.
- **`--adopt <path>`** registers the clone already at `<path>` under the weave root, reading its URL from its remote. A clone with several remotes refuses with `no-remote-url`, since the URL to record is a choice among them: remove the others, or name the URL (`rwv member add <url>`) when the clone sits at that URL's placement. A relative `<path>` resolves against the directory `rwv` runs in (or the `-C`/`-w` directory), symlinks in it are followed, and the member path recorded is the position of the location it leads to under the weave root containing it; from a workweave, a path inside the workweave names the primary's clone at the same position. No clone there (a bare repo counts as none) refuses with `no-clone-to-adopt`; a location under no weave root refuses with `adopt-path-outside-weave`; a workweave path holding a clone that is not a worktree of the primary's refuses with `foreign-clone-in-workweave`.
- **`--new <address>`** creates a repo; see below.
- **Anything else** — a plain path, relative or absolute — refuses with `unresolvable-repo-source`, naming both the `file://` and the `--adopt` spelling. A URL-shaped argument no registry can place (`https://example.com`) refuses with `no-matching-registry`.

| Flag | Effect |
|---|---|
| `--role <role>` | Sets the role (`owned` / `fork` / `dependency` / `reference`). Defaults to `owned`. For a member the manifest already lists, a role other than its own refuses (`inapplicable-flag`), naming `rwv member set-role` |
| `--adopt` | Register an existing clone; the positional argument is its path (relative to the invocation directory) under the weave root. Conflicts with `--new` |
| `--new` | Create a new repo instead of cloning; the positional argument becomes a creation address (a bare registry name, or `registry/owner/repo`) rather than a URL or path. See `rwv explain member`. |
| `--no-recurse-submodules` | Record `recurse-submodules = false` for the new member, so new checkouts of it leave its submodules uninitialized. For a member the manifest already lists that recurses, the flag refuses (`inapplicable-flag`), naming `rwv member set-recurse-submodules` |
| `--param <name>=<value>` | A creation parameter for `--new` (repeatable). Requires `--new` |
| `--params-json <json>` | The same parameters as one JSON object of string values. Requires `--new` |
| `--no-materialize` | Skip the install hooks; regeneration still runs, and `rwv materialize` runs the hooks later |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

`rwv member add` writes to CWD's workspace's manifest (the active workspace's `rwv.toml`), not always primary's.

**A clone already at the placement.** When the URL's placement already holds a git clone, `member add` registers it only if one of its remotes has a URL equivalent to the one given (`Directory already exists at '<path>', skipping clone`). A clone of any other remote, or one with no remote, refuses with `foreign-clone-at-placement`, naming `rwv member add --adopt <path>`; nothing is written. A link at the placement is followed to a clone outside the weave, and `--adopt <path>` takes that link's own path too; one that leads into another workspace refuses with `foreign-clone-at-placement`. Anything at the placement that is not a clone (a directory, empty or not, or a file) refuses with `non-clone-at-placement`, naming it; so does one at the workweave's own placement when `member add` or `member add --adopt` runs from a workweave.

**Canonical path.** Every URL lands at `<registry>/<owner>/<repo>/`. `<registry>` is the matched built-in registry's name (`github`, `gitlab`, `bitbucket`) when the host is one of those; for a host none of them recognize, it's the URL's own host (e.g. `git.corp.example/team/repo/`); for `file://`, which has no host, it's `local`.

**Shared-clone warning.** If the target clone directory is already registered by another project in the same weave, `rwv member add` proceeds (the manifest entry is added to the active project as usual) and emits a warning to stderr naming the other project(s). Sharing a clone across projects is legal — the same repo can be a `dependency` in one project and `owned` in another — but is worth flagging so accidental double-registration is visible.

### `rwv member remove <repo> [...]`

Remove the repository from `rwv.toml`, regenerate integration-managed workspace files, re-run integration install hooks, and commit the removal with the member's pin dropped from `rwv.lock` and the files it regenerated, leaving every other uncommitted edit where it is. Uncommitted changes to other tracked files of the project repo, marked to commit or not, stay out of the commit and as they are, named in one line. If the entry was already removed from `rwv.toml` by hand, `rwv member remove` converges the integration files and optional checkout deletion (`--delete`) to match. `rwv.toml`, `rwv.lock` and the files are written together or not at all, and the commit follows once the hooks have run; if it's killed in the middle, the next `rwv` command that writes there finishes it and says so, and if it's killed later, before the commit, the next `rwv` command names the line to run, the same command again. A hook that fails is named, and the commit is made without its file. Without `--delete` the clone stays on disk, and the verb says so and names the command that removes it.

| Flag | Effect |
|---|---|
| `--delete` | Once the member is off the list, also delete this workspace's checkout of the repo: the canonical clone at primary, the workweave's worktree inside a workweave, along with the branch the workweave holds in the canonical clone where that has landed. It goes only where nothing is only in it and nothing needs it. Else it stays, the output names what holds it, and the exit status is `3`: see [What holds a checkout](#what-holds-a-checkout) |
| `--no-materialize` | Skip the install hooks; regeneration still runs, and `rwv materialize` runs the hooks later |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

#### What holds a checkout

No flag lets a checkout go over these; once none is left, the same line deletes it, although the member is off the list.

- **in the primary**, for the clone: an edit or an untracked file, one hidden from the
  VCS too (git: skip-worktree, assume-unchanged); an ignored file, but for what an
  enabled integration declares as its tool's output (`target`, `node_modules`,
  `.venv`); an operation stopped in it; a commit no remote has, whatever names it (a
  branch, a tag, a restore point, edits set aside, a ref of a tool's); a tag with a message of
  its own that no remote has; a hook, a config value or
  an exclude line that neither the VCS nor rwv wrote, but for who commits there (git:
  `user.name`, `user.email`), which goes and is named with its value; a checkout that stands on it, in
  a workweave or made by hand, one whose folder is missing too; and another project
  that lists it, or whose `rwv.toml` does not read;
- **in a workweave**, for the checkout: an edit, an untracked or an ignored file and a
  stopped operation, as above; a commit on no branch that nothing else has; and a lock
  (git: `git worktree lock`), with the line that unlocks it. Commits on a branch, hooks,
  config and edits set aside are in the clone and stay there;
- **in both**, a repository inside it that is no submodule. A submodule is judged by
  what is in it, as the clone is, and an untouched one goes.

Remotes are asked what they have now. One that does not answer counts as having nothing, and is named.

A full clone or a checkout of another clone in the place of a workweave's worktree stays, named. Of a link there only the link goes. A missing folder is named with what the clone's record of it holds; the record stays.

### `rwv member move <repo> [...] --to <project>`

Move members to another project. Each entry goes over as it is committed, with its role and every other field, from the project the verb runs in to `<project>`, with its pin from `rwv.lock`. Each project repo takes one commit, and both are made or neither: a commit hook that refuses in either leaves both projects as they were, and a move that is killed is ended by the next `rwv` command that writes there. Where an install hook runs, the files of both change first and the commits follow it; killed in between, the next command names the line that makes them, which is the same command. The clone stays where it is: both projects key it by the same path, so nothing is cloned, placed or deleted, and the weave-root links and install hooks refresh the way `rwv member add` and `rwv member remove` refresh them for a project the root does or does not present.

Refused before anything is written: a repo the source does not list (`repo-not-in-manifest`), a repo the destination already lists (`repo-already-in-project`, naming `rwv member remove <repo>` for dropping it from the source alone), an entry with a change in the source's `rwv.toml` that is not committed (`member-entry-uncommitted`), `--to` the source project itself, a project that does not exist, and one whose folder is a link to a repository elsewhere. Another uncommitted edit of either `rwv.toml` stays where it is.

| Flag | Effect |
|---|---|
| `--to <project>` | The project to move the members to. Required |
| `--project <name>` | Move them out of this project instead of the active project (does not change `.rwv-active`) |
| `--no-materialize` | Skip the install hooks; regeneration still runs, and `rwv materialize` runs them later |
| `--json` | Print one envelope once the move is done: `from`, `to`, and each member `moved` with its pin. See `rwv explain member` |

### `rwv member pin <path> <rev> [--commit]`

Pin a member at `<rev>`, a commit id or a name that resolves to one in the member's clone (a branch only the member's remote has, as last fetched, resolves to that remote's tip), in either direction, and align the member to the pin. This is the verb that gives a member its first pin when `member add` could not, and the one that moves a pin backward; it reports `re-pinned` when it does.

Where the member follows a declared branch (every member of a declared workspace, and a `dependency` or `reference` member of a feature), `<rev>` must be a commit that branch or its upstream reaches, or the verb refuses (`pin` `not on declared branch`). A `<rev>` the clone does not resolve and the remote has no branch of, as last fetched, refuses (`name` `no-such-branch`), naming `rwv fetch` for a branch published but not yet fetched. A member left detached with commits no branch holds is backed up first. A `<rev>` behind the branch's tip leaves the checkout at the tip, and the verb reports where it stands against the pin (`pin` `ahead` or `unpinned`). A pin at another commit than the one checked out is a person's: `rwv lock` and `rwv update --remote` leave it where it is, whatever is checked out later, until `rwv member pin <path> HEAD --commit` pins what is checked out; from there the pin goes on with the checkout. A workspace that holds no checkout of the member gets the pin only, and `rwv update` creates the checkout.

Every refusal is reported before the lock is written or the member moves. The lock, the member's move and, with `--commit`, the commit come all together or not at all: a hook that refuses the commit leaves everything as it was, and if the verb is killed in the middle, the next `rwv` command that writes there finishes it or takes it back, and says so. Where the declared branch takes in from one of another name, the pin is written, the member stays where it is, and the exit status is `3`. A detached workspace refuses (`alignment` `project detached`).

| Flag | Effect |
|---|---|
| `--commit` | Commit `rwv.lock` after writing it, with this member's pin alone, recording the re-pin in an `Rwv-Repin` trailer ([formats](./formats.md#re-pins-by-name-in-lock-commits)). Other uncommitted changes in the project repo stay out of the commit and as they are. Without it the lock is left written and uncommitted; the `rwv lock --commit` that later commits it records the re-pin the same way |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

### `rwv member set-branch <path> <branch> [--new] [--at <rev>] [--url <url>]`

Declare the branch the member follows. The two meanings have two spellings. Without `--new`, `<branch>` must exist, locally or on a remote as last fetched; one that exists nowhere refuses (`name` `no-such-branch`), naming `rwv fetch` (the branch may sit on a remote not yet fetched) and the same command with `--new`. With `--new`, `<branch>` must exist nowhere (else `name` `exists`, naming the spelling without it) and is created.

In a declared workspace, and for a `dependency` or `reference` member of a feature, the member is re-pinned to the branch's tip, or to `--at <rev>` on the branch or its upstream (else `pin` `not on declared branch`), in either direction and by name (`re-pinned` is reported when it moves backward). With `--new` the branch is created at the member's pin, or at `--at`, and pinned there. The member then switches onto the branch, and the entry and the pin are committed together; a detached HEAD holding commits no branch has is backed up first. An existing branch ahead of `--at` is reported: a landing merges into its tip, so a pin that must stay put needs a branch of its own (`--new --at <rev>`). A branch another live weave branch also declares is reported as the fact `shared`, listing them.

For an `owned` or `fork` member of a feature only the entry changes: `--at` is refused (`inapplicable-flag`), the member and its pin stay, and with `--new` the branch is created at the branch the feature lands into's pin of the member.

`--url <url>` sets the member's url in the same commit, as `member set-url` does. A branch name a feature of that name uses refuses (`name` `feature`). Every refusal is reported before anything changes. The branch, the member's move, the files and the commit come all together or not at all, as with [`rwv member pin`](#rwv-member-pin-path-rev---commit); where an install hook is to run, the files and the move come first, the hook runs, and the commit follows. The commit holds the entry and the pin and nothing else the project repo holds uncommitted. The aligning verbs, `lock`, `push` and `status` report each entry change as `member-changed`, with the previous and the new value and the old branch's unpushed commits, until the push branch carries it or it is restored.

| Flag | Effect |
|---|---|
| `--new` | Create the branch |
| `--at <rev>` | Pin at this commit of the branch or its upstream; with `--new`, create the branch there |
| `--url <url>` | Also set the member's url |
| `--no-materialize` | Skip the install hooks; regeneration still runs, and `rwv materialize` runs the hooks later |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

### `rwv member split-branch <repo>...`

On a declared branch, keep the commits only this branch holds off a member branch other live weave branches declare too. Each named member whose checkout holds such commits on the shared branch (`pin` `unpinned`, which `rwv status` and `rwv lock` report with this line filled in) is given a branch of its own, named after the checked-out branch, at the commit its checkout is on (a branch of that name that the checkout's commit already holds, checked out nowhere, is moved forward to it); the checkout switches onto it, and the member's entry declares it and its pin records it, committed as `rwv member set-branch` commits, with one commit for all the members named. The shared branch goes back to the newest commit something else holds: its upstream as last fetched, the lock's committed pin, or a pin of a live lock. Its tip stays reachable from the new branch. All of it happens for every member named, or none of it: a commit hook that says no leaves every branch and file as it stood. Where an install hook has run and the commit after it fails, the branches and the files stand, and the output names `rwv lock --commit`, which commits them.

The members are named: there is no form that picks them. Every named member is judged before anything changes. A path the manifest does not list refuses (`repo-not-in-manifest`). A member that cannot be split refuses (`branch-not-splittable`), naming why: it carries no commits only this branch holds on a shared branch; those commits do not sit after every commit something else holds on the shared branch; the branch it would create holds commits the checkout lacks or is checked out elsewhere, locally or on a remote; the shared branch is checked out in another workspace; or a remote's copy of the shared branch already holds commits no lock pins, since moving it back would rewrite what is published; or the member has no checkout in this workspace. An edit of a tracked file refuses too (`edits`), and so does a branch of the new name that takes in from one of another name (`push-branch`). Where splitting would have to guess, the refusal names `rwv member set-branch <m> <branch> --new --at <rev>`, which gives the member a branch of its own and leaves the shared one as it is.

| Flag | Effect |
|---|---|
| `--no-materialize` | Skip the install hooks; regeneration still runs, and `rwv materialize` runs the hooks later |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

### `rwv member set-url <path> <url>`

Set the member's url. The branch the member sits on in this workspace, when its upstream is on the old url's remote and it has no push remote of its own, takes the new url's remote's branch of the same name as its upstream; a branch that has diverged from it refuses (`push-branch` `diverged`) before anything changes. A new url whose remote name another url holds refuses (`name` `taken`). The verb adds no remote and fetches nothing: where no remote of the clone has the new url, or that remote holds no copy of the branch as last fetched, it reports that the branch relinks to the new url once a fetch finds it there, naming `rwv fetch` (which adds the url's remote first), and the aligning verbs report the same until one relinks it. A url change that arrives by a merge relinks the same way at the next aligning verb, reported with the entry changes. Where the member has no clone in this workspace, or its old url names no remote (`unresolvable-url`), there is nothing to relink: the verb records the url and says that `rwv update` clones the member. The entry and the lock's url are committed alone, together with the relink or not at all: a commit hook that refuses leaves all of it as it was. No install hook runs. A url that names the same place in another spelling (`https://` for `git@`, with or without `.git`) is written as you typed it and relinks nothing; the clone's remote keeps its url, and the output has the line that changes it there. A user name or password in the url is written into `rwv.toml` and `rwv.lock` as typed, and printed as `***`.

For the project repo, `<path>` is `projects/<name>`: the verb records the remote that has `<url>` as the project repo's url remote, which `rwv push` publishes the project repo to, adding the remote first when the repo has none for the url (a name another url holds refuses, `name` `taken`). It changes nothing in `rwv.toml` and commits nothing. With several remotes and none recorded, a branch with no push remote of its own has no push target; this records one. A remote that spells the place otherwise keeps its url, with the same line in the output.

| Flag | Effect |
|---|---|
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

### `rwv member place <path>`

Key the member's entry at the path its url places it at, and move its clone there. The destination is derived from the entry's url, never typed, so the verb cannot create a `placement-disagreement`; it repairs one. The entry keeps its url, role, branch and settings, and the lock's pin moves to the new key unchanged. The clone, the entry, the pin and the generated files change together or not at all, and one commit has them, once the hooks have run; if it's killed in the middle, the next `rwv` command that writes there finishes it and says so, and if it's killed later, before the commit, the next `rwv` command names the line to run, the same command again. A commit hook that refuses leaves the clone where it was. Everything in the clone goes along as it stands: edits, untracked and ignored files, what is set aside, a stopped operation. A checkout linked to the clone, in its folder or elsewhere (a worktree, for git), works on from the new place; one whose folder isn't there is named, exit 3, and has to be led there once it's back (for git, `git worktree repair <folder>` in the clone). Either way the clone is left holding a remote at the entry's url, added beside its other remotes, before anything else, when none has that url, and named in a line; so `rwv member set-url` then `rwv member place` is a whole rename. A key that is already the placement changes nothing else. It runs in the primary weave, since a workweave's checkout of the member is a worktree of the canonical clone, and refuses elsewhere (`wrong-checkout-kind`). Where a clone of the entry's remote already stands at the placement and nothing stands at `<path>`, the clone stays and only the entry moves: that is the state `rwv doctor` reports as `dangling-reference` with a `clone_at_placement`. The verb refuses, before anything changes, a `<path>` the manifest does not list (`repo-not-in-manifest`); a url that places the member nowhere (`unresolvable-repo-source`), the repair being `rwv member set-url`; a placement another entry holds, or both paths holding something (`occupied-placement`); a remote name the added remote would take that another url holds (`name` `taken`); a placement holding a directory or file that is not a clone (`non-clone-at-placement`) or a clone of another remote (`foreign-clone-at-placement`); a `<path>` another project lists (`shared-clone-referenced`); neither path holding a clone (`missing-canonical-clone`); a clone that would not be whole after the move, because it is a link, a checkout linked to it has a submodule, it borrows objects from a path written relative to it, or git is at work in it, naming which; and a clone that workweaves hold worktrees of, naming each (`clone-topology`), which are to be landed and retired first.

| Flag | Effect |
|---|---|
| `--no-materialize` | Skip integration install hooks; `rwv materialize` runs them later |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

### `rwv member set-role <path> <role>`

Change the repo's `role` in `rwv.toml`, regenerate integration-managed workspace files (a `reference` repo leaves every ecosystem's build graph), run the [install hooks](./integrations/index.md#hook-points) that the change gives work, and settle the repo's files: a `reference` repo's tracked regular files lose their write bits; any other role restores owner write permission. If `role` was already edited in `rwv.toml` by hand, `rwv member set-role` converges the on-disk permissions and integration files to match, and a role you typed there and did not commit gives way to the one you name, which the output says. Refuses a change to `reference` while the repo has uncommitted changes to tracked files. The role and the files are written together or not at all, and the commit follows once the hooks have run; if it's killed in the middle, the next `rwv` command that writes there finishes it and says so, and if it's killed later, before the commit, the next `rwv` command names the line to run, the same command again. A hook that fails is named, and the commit is made without its file. The change is committed alone: any other uncommitted edit to `rwv.toml` stays uncommitted, and so do uncommitted changes to other tracked files of the project repo, named in one line.

| Flag | Effect |
|---|---|
| `--no-materialize` | Skip the install hooks; regeneration still runs, and `rwv materialize` runs the hooks later |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

### `rwv member set-recurse-submodules <path> <true|false>`

Set the repo's `recurse-submodules` in `rwv.toml` and regenerate integration-managed workspace files. The setting says whether a new checkout of the member populates the submodules it records, and whether the alignment of `rwv update`, `rwv sync`, `rwv land` and `rwv pull` moves a populated one, on no branch and holding no edits, to the commit its member records; a checkout that already exists keeps the submodules it has. `true` is the default and is not written out. If the key was already edited in `rwv.toml` by hand, `rwv member set-recurse-submodules` converges the integration files to match, and a value you typed there and did not commit gives way to the one you name, which the output says. The change is committed alone, as `member set-role`'s is, in one commit, which also stops tracking what each weave generates for itself. No install hook runs. All of it is written or none. If it's killed in the middle, the next `rwv` command that writes there finishes it and says so; one that only reads tells you. Exit 3 where something stays as it is, named with why.

| Flag | Effect |
|---|---|
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

### `rwv integration`

Turn an integration on or off, or set one key of its `[integrations.<name>]` table in the active project's `rwv.toml`. Each form makes one commit, of its own change, the files its regeneration wrote and the lock files the install hooks made, and leaves every other uncommitted edit of the project repo uncommitted, as the `rwv member` setters do. A value `rwv.toml` already holds is not rewritten, but the generated files are regenerated. A name no built-in integration has, a key it does not read and a value that is not TOML are refused (`unknown-integration-setting`), listing the accepted names or keys. So is, before anything is written, a table of any integration that does not read, and a project with two rivals on.

The install hooks run once the files stand, and the commit comes after them. A tool that fails is named together with what the commit has of its lock file, the old one or none; the setting is committed all the same, exit 0. A lock file that you had changed and not committed is kept as a restore point before its tool goes on from it, and stays out of the commit, with the two lines that commit it. If the command is killed before its commit, the next `rwv` command in the weave says so and names the line to run, the same command again; what you had not committed never gets into the commit. Another `rwv` command can write in the project while a tool runs, and what it did stays. If somebody sets the very key to something else meanwhile, theirs stays, nothing is committed, and the exit status is 3.

### `rwv integration set-enabled <name> <true|false>`

Write `enabled` for the integration. Turning it on authors the managed files it declares and commits them with the key. Turning it off strips what the integration authored, its regions, the files `rwv` or its tool wrote whole and its weave-root links, in the same commit; what you had changed there is kept as a restore point first.

| Flag | Effect |
|---|---|
| `--no-materialize` | Skip the install hooks; regeneration still runs, and `rwv materialize` runs the hooks later |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

### `rwv integration swap <from> <to>`

Turn `<from>` off and its rival `<to>` on, in one commit that carries the files each one's change authored and stripped. `<from>` must be enabled and the two must be rivals (`npm-workspaces` and `pnpm-workspaces`): two integrations that are not rivals, or two of which neither is on, are refused (`integration-swap-unavailable`), naming `set-enabled`. Where `<from>` is already off and `<to>` on, nothing changes and the generated files are regenerated. `set-enabled <to> true` while a rival is on is refused (`rival-integrations-enabled`), naming this verb.

| Flag | Effect |
|---|---|
| `--no-materialize` | Skip the install hooks; regeneration still runs, and `rwv materialize` runs the hooks later |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

### `rwv integration set <name> <key> <value|--unset>`

Write any other key of the integration's table. `<value>` is a TOML value: quote a string (`'"sccache"'`) and bracket a list (`'["turbo.json"]'`). `enabled` is refused (`inapplicable-flag`), naming `set-enabled`. `--unset` removes the key, whatever it holds, so the integration's default applies; a key the table does not hold is reported and nothing changes.

Every integration with an install hook (`npm-workspaces`, `pnpm-workspaces`, `uv-workspace`, `cargo-workspace`) takes `install`, a boolean that defaults to `true`; on any other it is refused as `unknown-integration-setting`. `rwv integration set <name> install false` stops every verb running that integration's install hook, `rwv materialize` included, and each verb that would have run it says so with a `[skipped]` line naming `rwv integration set <name> install true`. A verb other than `rwv materialize` whose hook runs and fails reports the failure the same way and exits 0, naming `install false` as the way to stop the hook running.

| Flag | Effect |
|---|---|
| `--unset` | Remove the key instead of writing a value |
| `--no-materialize` | Skip the install hooks; regeneration still runs, and `rwv materialize` runs the hooks later |
| `--project <name>` | Operate on this project instead of the active project (does not change `.rwv-active`) |

### `rwv activate <project>`

Switch the active project in the primary weave. `rwv activate <project>` is project selection plus materialization: it updates `.rwv-active`, then does what [`rwv materialize`](#rwv-materialize-) does for the project the weave root now presents — surfaces weave-root symlinks for the project's existing integration and static files and runs integration install hooks (`npm install`, `pnpm install`, `uv sync`, `cargo fetch`). It does not rewrite integration workspace files to pick up `rwv.toml` changes: after the hooks it reports a missing or drifted one as a warning naming `rwv doctor --fix`, as `rwv materialize` and `rwv workweave create` do.

| Flag | Effect |
|---|---|
| `--update` | Align the project's members as `rwv update` does, then activate. A shared member with uncommitted changes still refuses, before anything moves; one the alignment leaves where it is refuses the activation afterward |
| `--no-materialize` | Skip integration install hooks for a fast context-switch; `rwv materialize` runs them later |

`rwv activate` moves no checkout. A member the project and the project the weave root presents both list has one checkout, and the incoming project's install hooks run against it, so `rwv activate` refuses, before changing anything, while such a member holds uncommitted changes or an operation in progress (`edits`) or is not where the incoming project's checked-out branch puts it (`alignment`). The `edits` refusal offers committing the changes or setting them aside; the `alignment` refusal offers `rwv activate <project> --update`. A project already presented is never refused over its own members.

An install hook whose tool is not on `PATH` does not fail the verb: it prints ``[warning: tool-missing] <integration>: <tool> is not on PATH, so this integration's install hook did not run; install <tool>, then run `rwv materialize` `` (finding kind `tool-missing`) and the other hooks still run. This holds for every verb that runs install hooks. Every line a verb prints for a side effect it skipped is listed under [Skipped side effects](#skipped-side-effects). A hook whose tool runs and fails does not fail `activate`: the failure is reported as a skipped effect and `activate` exits 0.

The links and `.rwv-active` change together or not at all, before the install hooks run. `rwv activate` exits 3 where the project is active and something is left for you to settle: a file, folder or link of yours in a link's place, a lock file that a tool wrote at the weave root, a tracked file that each weave makes for itself, a changed part of `rwv`'s that a host setting goes into, or a lock file that can't be kept, so that its tool was not run. The output names each with what settles it.

`.rwv-active` is the single source of truth for the active project; CWD does not override.

Refuses if an operation elsewhere holds the op record covering this workspace (`op-in-progress`).

### `rwv materialize [...]`

Reconcile integration-managed workspace files, weave-root symlinks, and install hooks for the project this checkout already presents: the materialization step of `rwv activate`, without the project selection. Valid in both a primary weave (for `.rwv-active`) and a workweave (for `.rwv-workweave`). Takes no project name; at a primary with no active project it refuses and points to `rwv activate <project>`. Refuses if an operation elsewhere holds the op record covering this workspace (`op-in-progress`).

`rwv materialize` does the following. Steps 1 to 5 are one change, with at most one commit, and are made together or not at all; the install hooks run after it:

| Step | Contract |
|---|---|
| 1. Disabled-integration cleanup | Strips marked regions from co-owned files and deletes whole files authored by integrations now disabled in `rwv.toml`, along with their weave-root symlinks, what you changed there kept as a restore point first (`disabled-integration-artifact` in `rwv doctor`, which has no auto-fix arm so deletion stays explicit here). Drops attestations for files no enabled integration generates |
| 2. Files each weave makes | Takes one that the project tracks, such as the `.cargo/config.toml` that holds `rustc-wrapper`, out of the commits, in the commit of step 1; the file stays |
| 3. Host settings | Fits host-dependent settings, such as the cargo `rustc-wrapper` key, to this machine |
| 4. Surfacing repair | Re-creates missing or broken weave-root symlinks for the project, and removes each one `rwv` recorded surfacing at a name the project no longer declares, naming it. Takes in a lock file that a tool wrote there in the place of its link |
| 5. Undeclared links | Only with `--remove-undeclared-links`: unlinks weave-root symlinks at names the project no longer declares, naming each one |
| 6. Install hooks | Runs each enabled integration's non-advancing install command (`npm install`, `pnpm install`, `uv sync`, `cargo fetch`) without moving existing dependency pins, except for an integration whose `install` is `false`, which is reported as skipped. A hook that fails fails the verb, which is the only verb it does. A generated lock file whose inputs changed (`derived-state-stale`) is re-derived here, by the tool that writes it. A tool goes on from its lock file as it stands; one that is neither as committed nor as `rwv`'s last run of the tool left it is kept as a restore point first, and the output gives the line that brings it back where the tool then changes it. A lock file git ignores is kept nowhere |

`rwv materialize` does not rewrite integration workspace files to pick up `rwv.toml` changes: after the install hooks it reports a missing or drifted `package.json`, `go.work` or `Cargo.toml` region as a warning naming `rwv doctor --fix`, which regenerates it.

Every step reads what the project's integrations declare, so an integration that cannot read its own `[integrations.<name>]` block stops the verb before its first step. For example, an unknown key in a `cargo-workspace` `members` entry makes `rwv materialize` refuse, changing nothing (`nothing was changed`), and list the block with the field to correct. Over the same block `rwv member add`, `rwv member remove`, `rwv member set-role`, `rwv member set-recurse-submodules` and `rwv update` refuse and leave `rwv.toml` unchanged, and `rwv activate` refuses and leaves the weave root as it is.

| Flag | Effect |
|---|---|
| `--regenerate` | Have each tool write its lock file from nothing instead of going on from the one that stands. One that was changed is kept as a restore point first, as above |
| `--remove-undeclared-links` | Unlink weave-root symlinks at names the active project no longer declares (the files they point at are untouched) |

`rwv activate`, `rwv member add`, `rwv member remove`, `rwv member set-role`, `rwv update --remote` and `rwv doctor --fix` run the same hooks and keep a changed lock file in the same way. `rwv activate --no-materialize` selects a project without running the hooks.

## Exit status

| Status | Meaning |
|---|---|
| `0` | The verb completed everything it set out to do. |
| `1` | The verb stopped: a refusal, a failed repo, a conflict parked for `--continue` or `rwv abort`. |
| `2` | The arguments did not parse. |
| `3` | The verb completed and left part of the work to you. [`rwv clone`](#rwv-clone-source-dir-) ends so when a member is left with no pin or at a pin no ref reaches, or could not be cloned; its report and `--json` envelope list each member. [`rwv clone`](#rwv-clone-source-dir-) and [`rwv init`](#rwv-init-name---history-h---provider-registryowner---no-activate---adopt-project-repo) end so, too, when the activation leaves something for you to settle, as `rwv activate` does. [`rwv update`](#rwv-update-) and [`rwv pull`](#rwv-pull-) end so when a member is left at a pin that no ref reaches and its remote did not give; the other members are aligned. [`rwv branch delete`](#rwv-branch-delete-w---target-t---discard-unlanded---delete-remote---delete-remote-unlanded-repo---json---project-name), `rwv workweave delete` and `rwv land --retire` end so when the deletion rule keeps a branch; the output and `--json` `survivors` list each with its reason. `rwv update`, `rwv switch`, `rwv branch create` and `rwv member add` end so in a workweave when a member stays without its checkout because a link, a full clone or a checkout of another clone stands in its place, or its clone's record of a deleted one is locked, holds a stopped operation or does not read; the output names it and what ends that. `rwv branch create` ends so, too, when a member stays because the branch it declares takes in from one of another name, and `rwv switch` when a member is on such a branch already; `rwv switch` and `rwv branch create` in a primary end so when a pin is not in a member's clone. `rwv sync --recurse` ends so when a branch of the tree did not take in its target; the output lists each with why. [`rwv lock --merge-driver`](#the-lock-merge-driver) ends so when it left the lock conflicted. `rwv workweave create`, `rwv clone`, `rwv member add` and `rwv update` end so when a `post-checkout` hook failed; the output has the line that runs it again. A verb that changes `rwv.toml` (`rwv member`, `rwv integration`, `rwv branch set-history` and the `rwv workweave` setters), `rwv update --remote`, `rwv lock --commit` and `rwv materialize` end so when a file an integration generates, or `rwv`'s part of a file, stays as it stands because you changed it, because nothing says that `rwv` wrote it, or because nobody can say; the output names each with why. Your own part of a file staying out of a commit is no such case. |

A status of `3` is a finished run, not a failure: everything the verb could do was done, and the output names what remains.

## Skipped side effects

A verb that leaves out a side effect it would otherwise perform says so on
stderr, in a line naming the verb that performs it. A run that skipped
nothing prints none of these lines, and none of them changes the exit code. An
install-hooks line prints only where an enabled integration's hook would have
run its tool: a project with no member its integrations install for skips
nothing.

| When | Line |
|---|---|
| `--no-materialize` on `activate`, `member add`, `member remove`, `member set-role`, `update`, `pull`, `workweave create` or `clone` | ``[skipped] core: the install hooks did not run (--no-materialize); `rwv materialize` runs them`` |
| `member add`, `member remove`, `member set-role` or `update --remote` inside a workweave, which never run hooks there | ``[skipped] core: the install hooks did not run (an authoring verb runs none inside a workweave); `rwv materialize` runs them`` |
| `member add`, `member remove`, `member set-role` or `update --remote` with `--project <name>` naming a project the weave root does not present: the files are regenerated and the verb stops there | ``[skipped] core: the weave-root links were not refreshed (`<name>` is not the project this weave root presents); `rwv activate <name>` refreshes them`` and ``[skipped] core: the install hooks did not run (`<name>` is not the project this weave root presents); `rwv activate <name>` runs them`` |
| `update --remote` with `--role` or `--repo`, which regenerates nothing and runs no hooks | ``[skipped] core: the integration files were not regenerated (the update was narrowed by --role or --repo); `rwv doctor --fix` regenerates them`` and ``[skipped] core: the install hooks did not run (the update was narrowed by --role or --repo); `rwv materialize` runs them`` |
| `clone <source>` while another project is active (on stdout in text mode, stderr under `--json`) | ``rwv clone: skipping auto-activate (project '<active>' already active); `rwv activate <cloned>` selects it and runs its install hooks`` |
| `init <name>` while another project is active (on stdout) | ``rwv init: skipping auto-activate (project '<active>' already active); `rwv activate <name>` selects it and runs its install hooks`` |
| `update`, its project already active, when it cloned a missing member or realigned one to its pin | ``[skipped] core: the install hooks did not run (project `<project>` is the one presented here, and aligning its members runs none); `rwv materialize` runs them`` (with `--project` naming a project the root does not present, the `rwv activate <project>` form above) |
| An integration whose `install` is `false`, on every verb that would run its hook, `rwv materialize` included | ``[skipped] <integration>: the install hook did not run (`install = false` in `[integrations.<integration>]`); `rwv integration set <integration> install true` turns it back on`` |
| An install hook that runs and fails, on every verb that runs hooks except `rwv materialize`, which fails instead; `rwv integration` names after `<error>` what its commit has of the lock file | ``[warning] <integration>: the install hook failed, and this verb went on without it: <error>; `rwv materialize` retries it once the host is ready, and `rwv integration set <integration> install false` stops it running`` |
| An install hook whose tool is not on `PATH`, on every verb that runs hooks | ``[warning: tool-missing] <integration>: <tool> is not on PATH, so this integration's install hook did not run; install <tool>, then run `rwv materialize` `` |

Under `--json`, at every `-j`, the `rwv clone`, `rwv update` and
`rwv update --remote` envelopes, and `rwv pull`'s, carry a `skipped` array, present and empty when nothing was
skipped. Each record has `effect` (`install-hooks`, `integration-files`,
`weave-root-links` or `activation`), `reason` (`no-materialize`,
`inside-workweave`, `narrowed`, `install-disabled`, or an object: `tool-missing` with the tool,
`hook-failed` with the `error` and `stop`, the command that stops the hook,
`not-presented` or `project-already-active` with the project), `remedy` (the
command), and `integration` for a single integration's hook. For example:

```json
"skipped": [
  { "effect": "integration-files", "reason": "narrowed", "remedy": "rwv doctor --fix" },
  { "effect": "install-hooks", "reason": "narrowed", "remedy": "rwv materialize" }
]
```

## Scripting helpers

The verbs that serve shell scripts and agent harnesses rather than a workflow step.

### `rwv prime [--no-suppress]`

Emit structured workspace context for agent system prompts: active project, repos, roles, the integrations that run, lock state. Suppressed when CWD is not inside a weave or workweave (use `--no-suppress` to always emit).

Use case: agent harness reads this on session start to bootstrap context.

### `rwv explain [--schema] [<verb> [<sub-verb>]]`

Per-verb reflection — *replaces hand-maintained `--help` scraping* in agent harnesses.

| Invocation | Returns |
|---|---|
| `rwv explain` | List of explainable verbs |
| `rwv explain <verb>` | Markdown bundle: purpose, invocation, output description, the URL of the JSON Schema (for `--json`-capable verbs), exit codes, examples, common errors |
| `rwv explain --schema <verb>` | The same bundle with each JSON Schema it names printed in full, as the published schema file has it. A page that names no schema refuses (`no-explain-entry`) |
| `rwv explain <verb> <sub-verb>` | The sub-verb's section of the verb's bundle (`rwv explain member add`), or the whole bundle where the page has no section of that name; a second word that is not a sub-verb of the verb refuses (`no-explain-entry`), naming the sub-verbs |
| `rwv explain <token>` | The entry for a refusal token, a `rwv doctor` finding kind or sub-kind, or a VCS error kind, as [Refusals](./refusals.md), [Doctor findings](./doctor-findings.md) and [VCS errors](./vcs-errors.md) print it. An unknown name refuses (`no-explain-entry`), suggesting a near match and listing the verbs. A sub-kind that more than one finding kind carries refuses (`ambiguous-explain-token`), naming the `<kind>/<sub-kind>` spelling for each |
| `rwv explain <kind>/<sub-kind>` | The entry for that kind's sub-kind, or the kind's entry where one entry covers all its sub-kinds |
| `rwv explain <axis>/<state>` | The entry for a state `rwv status` or a refusal prints on that axis (`rwv explain edits/dirty`), as [Refusals](./refusals.md#states) prints it, or the doctor finding's entry where the state is also a sub-kind. A bare state name serves the entry where one axis has that state, and refuses (`ambiguous-explain-token`) where several do, naming the `<axis>/<state>` spelling for each |

Every page it serves opens with a `rwv <version>` line — the same string `rwv --version` prints — and a blank line, so a saved copy says which build it describes.

Use case: agent harness asks "what flags does `rwv push` take, and what does it print?" — the bundle is authoritative. For `--json`-capable verbs (`status`, `doctor`, `clone`, `fetch`, `pull`, `update`, `sync`, `land`, `push`), the JSON Schema is embedded as a fenced code block inside the bundle.

The rendered bundles are checked in at `docs/reference/explain/` for offline browsing.

### `rwv resolve`

Print the weave root (workweave root if in a workweave, otherwise primary weave root). Useful in scripts:

```bash
cd $(rwv resolve)
```

Use case: one-shot path resolution from anywhere inside a workspace.

### `rwv completions <shell>`

Generate shell completions (bash, zsh, fish, etc.). Source the output in your shell rc file.

## Verbs that commit the project repo

Each verb below commits to the project repo (`projects/<name>/`) as part of its work, and leaves every other uncommitted edit where it is. The verb's own section says what its commit holds.

A setter (`rwv member`, `rwv integration`, `rwv branch set-history`, `rwv workweave set-link`, `set-copy` and `set-disposable`) commits HEAD's `rwv.toml` and `rwv.lock` with its own change in them. Of a file both `rwv` and you write (`Cargo.toml`, `package.json`, `pyproject.toml`, `<project>.code-workspace` and the like), `rwv`'s part goes in, as the committed `rwv.toml` asks for it, and your part stays uncommitted. A change of yours inside `rwv`'s part stays in the file too, named with its line and with every member that is missing from the file because of it. `rwv lock --commit` takes `rwv.toml` whole and does the same with the other files. What you had marked for commit in any of them stays marked, with the change in it, and every file that still holds an edit of yours is named. A marked `rwv.toml` or `rwv.lock` that does not parse is kept as a restore point first; `rwv member set-recurse-submodules` and `set-branch`, `rwv integration`, `rwv branch set-history` and the `rwv workweave` setters leave it marked as it is and name it. Where a hook of yours refuses the commit, what was marked for commit is as it was, and the files the verb wrote stay as it wrote them; `rwv member set-recurse-submodules`, `rwv branch set-history` and the `rwv workweave` setters write none then, and neither do `rwv integration` and `rwv member set-branch` where no install hook ran.

| Verb | Commit |
|---|---|
| `rwv init` | The new project's first commit: `rwv.toml`, `.gitattributes` and the integration files |
| `rwv member add`, `remove`, `place`, `set-role`, `set-recurse-submodules`, `set-branch`, `set-url` | The entry change with the pin, the lock and the regenerated files it implies |
| `rwv integration set`, `set-enabled`, `swap` | The key, with the managed files an enabled integration authors, the lock file its tool made and the files a disabled one stripped |
| `rwv materialize` | The strip it makes after a hand edit of `rwv.toml` disabled an integration |
| `rwv doctor --fix` | What its repairs rewrote: the regenerated integration files, one commit per project repo naming the findings repaired, with a file that also held edits of yours left uncommitted and named; and the rewrite of `rwv.toml` keys or the `.gitattributes` line an earlier release wrote |
| `rwv land`, `rwv cherry-pick` | The project commit recording every member's revision |
| `rwv sync`, `rwv pull` | The relock of what the operation composed |
| `rwv lock --commit`, `rwv update --remote --commit` | `rwv.lock`, with `rwv.toml` when it differs from the committed one |
| `rwv member pin --commit` | `rwv.lock`, with this member's pin alone |

Every other verb commits nothing to the project repo.

### `rwv setup claude [--uninstall]`

Register Claude Code hooks in `~/.claude/settings.json` (`SessionStart` and `PreCompact` running `rwv prime`; `WorktreeCreate` and `WorktreeRemove` running `rwv workweave --claude-hook`). Requires `~/.claude/settings.json` to exist already (refuses if absent). `--uninstall` removes all `rwv` hooks from `~/.claude/settings.json`.

## Project resolution

Project-scoped verbs (`member add`, `member remove`, `member set-role`, `member set-recurse-submodules`, `workweave create`, `workweave delete`, `workweave list`, `workweave set-default-create-basedir`, `lock`, `update`, `pull`, `fetch`, `push`, `sync`, `land`, `status`, `log`, `doctor`) pick their target project via a fixed chain, highest priority first:

1. `--project <name>` — the explicit override on the invocation.
2. `-w/--workweave <project>--<name>` — the `<project>--` prefix of the global workweave-selector flag names the project.
3. The weave root's own identity file — **one tier**, whose spelling follows the kind of root CWD resolved into:
   - `.rwv-workweave` marker, when CWD resolves inside a workweave. The marker names the project structurally.
   - `.rwv-active` pointer at a primary root — the file `rwv activate` maintains.

Step 3 is one tier rather than two ranked ones because the two files are **mutually exclusive**: a primary root carries the pointer, a workweave root carries the marker, never both. No invocation ever sees both answers, so there is no precedence between them to get wrong. `rwv doctor` enforces the exclusivity, reporting a root carrying both as a `weave-root-identity-conflict`.

The pointer is total at primary by construction: every path that creates a project leaves one active. `rwv init` and `rwv clone <source>` activate the project they create or clone when none is active. A missing pointer therefore arises from hand surgery, and is repaired without a guess only where nothing is left to guess: `rwv update` in a weave holding exactly one project activates it. Anywhere else a missing or stale pointer produces a corrective error, not silent structure inference. `rwv workweave create <name>` writes only the marker: a workweave's project is fixed at creation and cannot be switched, so there is no selection for a pointer to record.

### Target line — visibility when the pointer decides

When resolution falls through to step 3, the verb prints a target line to **stderr** before acting:

```
target: project tmuxcc (.rwv-active)
```

Explicitly (`--project` or `-w`) or structurally (workweave marker) resolved invocations stay silent — the operator already named the target, or the workweave did.

Stderr, not stdout, so the line never contaminates a `--json` verb's output. The line is prose, not a parse surface — no schema, no version, no consumer contract. The `resolution` block in `--json` output carries the resolved coordinate as machine data; provenance stays out of the JSON so agents assert on results, not on how they were reached.

### CWD inside another project

Changing into `projects/<name>/` does not select that project. When `.rwv-active` selects a different one and no `--project` is given, a verb that writes into its project — `member add`, `member remove`, `member set-role`, `member set-recurse-submodules`, `workweave create`, `workweave delete`, `workweave list`, `workweave set-default-create-basedir`, `lock`, `update`, `pull`, `fetch`, `push`, `sync`, `land`, `doctor --fix` — refuses (`cwd-in-inactive-project`) rather than write into the active project from the other's directory:

```
Error: CWD is inside projects/mobile/, but `.rwv-active` selects web, so this would act on web. Pass `--project mobile` to act on mobile, or `--project web` to act on web from here; `rwv activate mobile` switches the active project.
```

Reporting verbs do not refuse: `rwv status` and `rwv log` warn, naming `--project <name>` and `rwv activate <name>`, and report on the active project, and `rwv doctor` without `--fix` reports on the active project.

### Corrective errors

Each of these is a refusal and carries a token; the message ends with `rwv
explain <token>`, which serves that token's entry. [Refusals](./refusals.md)
lists every token, and a condition `rwv doctor` also reports keeps its entry on
[Doctor findings](./doctor-findings.md). A refusal that judged repo states
instead prints `rwv <verb>: <repo>: <kind> <state>` for each, its choices,
and one `rwv explain <kind>` per kind; the same page lists every kind, its
states and the choices each prints.

- **No active project** (`no-active-project`) — CWD is at a workspace primary with neither `--project` nor `.rwv-active` set. The error names the fix commands and, if projects exist under `projects/`, lists them as a menu:

  ```
  Error: no active project; run `rwv activate <name>` or pass `--project <name>`. Existing projects: foundations, tmuxcc
  ```

  In a workspace with no projects yet, the error suggests `rwv init` instead.

- **Stale pointer** (`dangling-active-project`) — `.rwv-active` names a project whose `projects/<name>/` directory does not exist:

  ```
  Error: active project `ghost` is set in `.rwv-active` but `projects/ghost/` does not exist; `rwv doctor --fix` clears the pointer, or `rwv activate <existing-project>` selects another project.
  ```

  `rwv doctor` reports the same condition under that same token and, under `--fix`, clears the file — one token, one entry, whichever surface you met it on.

- **Unreadable pointer** (`unreadable-active-project`) — `.rwv-active` is empty, cannot be read, or holds text that is not a project name:

  ```
  Error: /work/weave/.rwv-active names no project rwv can select (the file is empty). Run `rwv activate <project>` to select a project, or `rwv doctor --fix` to remove the file.
  ```

  The refusal is not read as "no project selected". `rwv doctor` reports the same condition under that token and, under `--fix`, removes the file; `rwv activate <project>` replaces it.

### Which verbs are project-scoped

| Category | Verbs | Resolution behavior |
|---|---|---|
| Project-scoped | `member add`, `member remove`, `member set-role`, `member set-recurse-submodules`, `workweave create`, `workweave delete`, `workweave list`, `workweave set-default-create-basedir`, `lock`, `update`, `pull`, `fetch`, `push`, `sync`, `land`, `status`, `log`, `doctor` (project-scoped checks) | Full chain; target line when the pointer decides |
| Project named positionally | `activate <project>` | Explicit already; no chain consulted |
| Workspace-scoped, no project | `init`, `abort`, `resolve`, `prime`, `explain`, `doctor` (cross-project scan) | No project selection involved |

## Selector grammar

`rwv fetch`, `rwv pull`, `rwv update`, `rwv push`, and `rwv status` share a selector surface for picking which repos to operate on or report. The [`rwv each`](./rwv-each.md) plugin takes the same flags and hands them to `rwv status`.

### Flags

| Flag | Selects on |
|---|---|
| `--role <kind>` | Repo role (`owned`, `fork`, `dependency`, `reference`) |
| `--repo <pattern>` | Repo's manifest path |

`--role` parsing is **case-insensitive** (`--role Owned`, `--role OWNED` both work).

`--repo` patterns match against the *member-repo path* (e.g., `github/chatly/server`), not against project repo paths.

### Pattern prefixes

`--repo` accepts three pattern forms:

| Prefix | Form | Example |
|---|---|---|
| (none) | Exact match | `--repo github/chatly/server` |
| `re:` | Regex | `--repo re:'^github/chatly/(server\|web)$'` |
| `glob:` | Glob | `--repo glob:'github/chatly/*'` |

### Union semantics

Repeated flags are **union**:

```bash
rwv fetch --role owned --role fork                  # owned ∪ fork
rwv push --repo github/chatly/server --repo github/chatly/web   # server ∪ web
```

There is no intersection syntax. To compose intersections, pipe `rwv status --json` through `jq`.

`--role` and `--repo` together act as **union** as well: `--role owned --repo glob:'github/chatly/*'` matches owned repos *or* repos under `github/chatly/`. To filter both, use `--role` alone or `jq` post-filtering.

## `--json` envelope convention

Every JSON-capable verb emits a self-describing envelope:

```json
{ "$schema": "<schema-url>", "<key>": [...] }
```

- `"$schema"` is one URL per release, the same for every run of that release.
- `"<key>"` is verb-specific:

| Verb | Envelope key |
|---|---|
| `rwv status --json` | `repos` |
| `rwv log --json` | `repos` |
| `rwv doctor --json` | `violations` (and `issues` for integration findings) |
| `rwv clone --json` | `outcomes` (and `left`) |
| `rwv fetch --json` | `repos` |
| `rwv pull --json` | `outcomes` (and `fetched`, `project`) |
| `rwv update --json` | `outcomes` |
| `rwv update --remote --json` | `repos` |
| `rwv sync --json` | `outcomes` |
| `rwv land --json` | `outcomes` |
| `rwv push --json` | `outcomes` |
| `rwv branch list --json` | `branches` |
| `rwv restore-point list --json` | `repos` |

The `sync` and `land` envelopes also carry `complete`: `true` when the op ran its last phase and cleared the op record, `false` when a phase parked it.

### Refused repos under `--json`

A refusal that judged repo states carries them as records, one per repo and axis:

```json
{ "path": "github/acme/lib", "axis": "edits", "state": "dirty", "listed": ["src/lib.rs"], "facts": [], "choices": [ { "id": "C13", "phrase": "commit your edits, or set them aside", "where": null, "run": ["git -C /work/github/acme/lib commit", "git -C /work/github/acme/lib stash push"] } ] }
```

- `axis` is the kind `rwv explain <axis>` serves; `state` is named as that page names it, and `choices` are the ones it lists for the state, in its order, with the commands spelled out under `run`. `where` is the directory a choice runs in when that is not where the verb ran, else `null`. `path` is the repo's manifest path, `projects/<name>` for the project repo; `workspace`, present only when the repo was judged in another workspace than the verb's (a landing's target), is that workspace; `subject`, absent when the state names nothing, is what it names (the operation in progress, the name taken).
- `rwv push --json` and `rwv sync`'s and `rwv land`'s envelopes carry them in `refused`, empty when nothing was refused on a repo's state; a `prune-refused` member record lists what keeps the checkout in `holds`.
- A verb that refused on repo states before printing anything prints the refusal envelope instead, `{ "$schema": "<url>", "refused": [...] }`, schema at `docs/reference/schemas/refusal.json`.

Schemas live at `docs/reference/schemas/<verb>.json` and are named by URL in the corresponding `rwv explain <verb>` bundle, and printed in full by `rwv explain --schema <verb>`.

### The envelope and `-j`

`-j` changes how a verb runs, never what `--json` prints: the envelope is the same under `-j 1` and `-j N`, printed once the verb is done, with its per-repo records sorted by repo path (`push`'s project-repo record last). Nothing streams on stdout. For per-repo progress as each repo finishes, use [`rwv each`](./rwv-each.md)'s `--joblog` and `--results`.

Exit semantics under `--json` match the text mode: non-zero when at least one per-repo outcome is `failed`, when a refusal stopped the verb, and for `sync` and `land` when a checkout replay could not prune is left on disk. The envelope still prints in that last case. A refusal's text always goes to stderr, under `--json` too.

## External commands

`rwv <verb>` where `<verb>` is not a core verb resolves to a `rwv-<verb>` executable on `$PATH` and execs it. This is the same convention `git` and `cargo` use for their external commands. Core verbs always win: clap matches them before external fallthrough runs, so a `rwv-status` on `$PATH` can never shadow the builtin, and naming a plugin after a future core verb makes it unreachable once that verb ships.

`rwv each` is such a plugin, shipped with `rwv`; see [rwv each](./rwv-each.md).

`rwv` projects the resolved workspace context into an environment envelope on every spawn — `RWV_VERSION`, `RWV_WORKSPACE`, `RWV_WORKWEAVE`, `RWV_WORKWEAVE_UNREGISTERED`, `RWV_PROJECT` — and propagates the child's exit status back verbatim. The child starts in the invocation directory — the `-C` directory, the `-w` workweave, or else the directory `rwv` was run from — so its relative arguments resolve the way a core verb's do. For the full contract — the envelope table (value and unset-condition for each variable), addressing back into `rwv`, exit-code semantics, discovery and naming, the write prohibition, and the `--json` compatibility guarantee — see the [plugin-protocol](./plugin-protocol.md) reference.

## Related

- [reference/plugin-protocol](./plugin-protocol.md) — the external-command wire contract in full
- [reference/rwv-each](./rwv-each.md) — the plugin that ships with `rwv`
- [reference/formats](./formats.md) — `rwv.toml`, `rwv.lock`, `.rwv-active`, `.rwv-workweave`
- [reference/roles](./roles.md) — role definitions and change-resistance semantics
- [reference/glossary](./glossary.md) — terminology lookup
- [reference/integrations](./integrations/index.md) — per-integration generated files and config
- [explanation](../explanation/index.md) — conceptual material referenced by these verbs
