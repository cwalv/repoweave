# rwv activate

## Purpose

Set the active project, symlink its ecosystem workspace files to the weave
root, and run integration install hooks (`npm install`, `uv sync`,
`cargo fetch`, etc.). The hooks materialize what current membership implies;
they never move a version an existing lock file pins.

`rwv activate <project>` is project selection plus materialization:
`rwv materialize` is the materialization step alone, for the project the
weave root already presents, and reports the integration files it leaves the
same way.

`activate` **moves no checkout**. A member that the project and the project
the weave root presents both list has one checkout, which activation leaves
where it is; see [Members shared with the presented project](#members-shared-with-the-presented-project).

`activate` **never authors integration content**: it surfaces the files
already committed in the project directory and wires up the workspace for
use. Regeneration belongs to the verbs that change what those files are
generated from; see [file-ownership](../../explanation/joints/file-ownership.md).
The one write it makes into them is a setting whose right value is a fact
about this machine rather than about `rwv.toml` — cargo-workspace's
`rustc-wrapper` key, present exactly where the wrapper is on `PATH` — which
every materialization brings to this host's answer.

### `.rwv-active`

`.rwv-active` is the single source of truth for the active project. It is a
plain text file at the weave root containing the project name. CWD does not
override it. Every verb that operates "on the active project" reads this file;
one that writes into its project refuses (`cwd-in-inactive-project`) when run
from inside a different project's `projects/<name>/`, naming `--project`.

`activate` writes `.rwv-active` as its last step, after all symlinks and
integration hooks have run. An install hook that runs and fails does not stop
it: the failure is reported as a skipped effect and `.rwv-active` is written.

### Members shared with the presented project

A member listed by both the project being activated and the project the weave
root presents has one checkout, and the incoming project's install hooks run
against it. `activate` refuses, before it changes anything, while such a member

- is shared while the incoming project's checked-out branch has no record
  (`target` `unrecorded`): `rwv fetch` looks for a record published but not
  yet fetched, and `rwv branch set-mode` says how the branch is used.
- has uncommitted changes, or an operation in progress (`edits`). The
  refusal offers committing the changes or setting them aside; it does not
  offer `--update`, which also refuses a member with changes.
- is not where the incoming project's checked-out branch puts it
  (`alignment`). The refusal offers `rwv activate <project> --update`.

`--update` aligns the incoming project's members as `rwv update` does — cloning
the ones missing and moving the ones whose commits stay on some branch — and
then activates. A shared member with uncommitted changes refuses first, before
anything moves. A shared member the alignment leaves where it is, because it
holds commits no other branch or restore point reaches, refuses the activation
afterward, with the commits listed and the choices that keep them.

A project the weave root presents is not refused over its own members, and a
weave root that presents no project has nothing shared.

### Integration file generation and ownership

`activate` does not rewrite integration workspace files to pick up
`rwv.toml` changes — it surfaces them. Unless `--no-materialize` is passed,
the host-dependent settings are brought to this host's answer first, so the
verification pass does not report as drift what this run settles. Then the
flow:

1. **Symlink removal:** any root-level symlinks from the previous activation
   that are owned by the integrations are removed (owner-scoped predicate:
   unlinked only if the symlink target resolves to
   `projects/<some-project>/<that-file>`). Before anything is removed, every
   path a link is wanted at is read: a real file, a directory, or a link of
   any other shape standing there refuses with every such path named and no
   link changed (`surfacing-path-occupied`). A link that already points where
   it should is left in place. A real file at a lock file's path is not
   refused: it is the tool's write that missed its link. `activate` names it
   ("not yet taken into …; run `rwv doctor --fix`") and leaves it, with its
   link left out — except the outgoing project's on a switch, which is taken
   into that project first. If that project's own copy differs and neither
   version control nor rwv's record holds it, the switch is refused with
   nothing changed (`conflicting-root-write`). `add`, `remove`, `update --remote`,
   `materialize` and `rwv doctor --fix` take it in and restore the link.
2. **Symlink creation:** new symlinks are created at the weave root pointing
   to `projects/<project>/<file>` for each file in the active integrations'
   union of `generated_files()` and `managed_files()` (Axis-1 surfacing). If
   one cannot be created, every link steps 1 and 2 had removed or created is
   put back before the error is reported.
3. **Install hooks:** integration install commands run against the now-in-place
   symlinks. A hook whose tool is not on `PATH` is skipped with a
   `tool-missing` warning and the other hooks still run; a hook that runs and
   fails is a warning naming `rwv materialize` to retry it and `rwv
   integration set <name> install false` to stop it, and `activate` exits 0.
   An integration whose `install` is `false` runs no hook and is reported as
   skipped. Suppressed by `--no-materialize`, and withheld while a generated
   file rwv attests holds content it never accepted — a hook re-runs its
   generator and records what it produces as accepted, which would answer that
   fork on the operator's behalf. Settle it with `rwv materialize
   --adopt-drifted` or `rwv materialize --regenerate-drifted`, which keeps no
   copy of what it discards, then rerun.
4. **Verification pass:** the integrations' checks and `verify()` run against
   what the steps above left — after the hooks, which are what write a
   generated lock file — to detect drift between on-disk generated content and
   what they would produce now (Axis-2 content drift). Drift is reported as a
   warning headed by its kind (`[warning: managed-file-drift] ...`), not an error — `activate` never authors
   content; the recovery hatch is `rwv doctor --fix`. The pass runs whether or
   not a hook failed.
5. **Write `.rwv-active`.**

The per-integration `verify()` pass (step 4) covers Axis-2 content drift
only — it does not assert that the surfacing symlinks themselves are present
and resolve correctly. The framework-level **Axis-1 surfacing check** is a
separate pass in `rwv doctor`: it asserts every file in the
`generated_files() ∪ managed_files()` union has a valid symlink at the weave
root. This distinction matters inside a workweave: `rwv activate` is refused
there (the project is fixed at creation), but `rwv doctor --fix` re-runs the
step-1 and step-2 surfacing primitive (`surface_symlinks`) bound to the workweave
directory — it creates missing or mis-resolved symlinks without re-selecting
the project, so it is safe and valid in a workweave. Use `rwv doctor --fix`
as the in-workweave recourse for any surfacing-symlink drift (e.g. a file
added to the manifest after the workweave was created, or a manual `rm` of a
surfaced symlink).

### Workweave restriction

`rwv activate` refuses when CWD is inside a workweave. The project is fixed at
workweave-creation time (`rwv workweave create <name>`); switching
projects inside a workweave would silently mutate primary's `.rwv-active` and
weave-root symlinks. Switch projects only from the primary weave.

## Invocation

```
rwv activate <project> [--update] [--no-materialize]
```

- `<project>` — project name to activate. Must have a corresponding directory
  at `projects/<project>/` with a valid `rwv.toml`.
- `--update` — align the project's members as `rwv update` does before
  activating, instead of refusing over a shared member that is not aligned for
  the project. A shared member with uncommitted changes still refuses.
- `--no-materialize` — skip integration install hooks (`npm install`, `uv sync`,
  etc.) for a fast context-switch. Useful when you are only switching to a
  different project's editors and tools, and the install state is already
  correct. `rwv materialize` runs them later, at primary or inside a
  workweave.

Run `rwv activate --help` for the full clap surface.

## Output

On success it ends with one line on stderr: `rwv activate: <project> is the
active project`.

Integration check findings and verification drift (if any) are reported as
warnings on stderr, after the install hooks' output, each headed by its finding
kind, which `rwv explain <kind>` serves and `rwv doctor --kind <kind>` selects
(drift is `managed-file-drift`):

```
[warning: <kind>] <integration>: <message>
```

Install hook output goes to stderr, the tools' own stdout included. A hook
skipped for a missing tool prints:

```
[warning: tool-missing] <integration>: <tool> is not on PATH, so this integration's install hook did not run; install <tool>, then run `rwv materialize`
```

With `--no-materialize`, the skipped hooks are said in one line naming the verb
that runs them:

```
[skipped] core: the install hooks did not run (--no-materialize); `rwv materialize` runs them
```

## Exit codes

- `0` — project activated successfully.
- non-zero — workspace could not be resolved, project cannot be loaded, called
  from inside a workweave, or one or more integration install hooks returned
  an error. A hook skipped because its tool is not on `PATH` is a warning,
  not an error.

## Examples

Activate the `web-app` project:

```
rwv activate web-app
```

Activate without running install hooks (fast switch):

```
rwv activate web-app --no-materialize
```

Activate a project that shares a member with the active one, aligning the
member first:

```
rwv activate web-app --update
```

Check what is currently active:

```
cat .rwv-active
```

## Common errors

- *`op-in-progress`* — an operation is recorded in this workspace or leases
  it. See `rwv explain op-in-progress` for what unblocks it.
- *rwv activate has no effect in a workweave* — called from inside a
  workweave. The project is fixed at creation time; switching is not
  supported in a workweave. `cd` to the primary weave and rerun. If you
  need to repair missing or mis-resolved surfacing symlinks inside the
  workweave, use `rwv doctor --fix` instead — it re-runs the surfacing
  primitive scoped to the workweave directory without re-selecting the
  project.
- *edits dirty* or *alignment on branch* for a member the project shares with
  the active project — the refusal described under
  [Members shared with the presented project](#members-shared-with-the-presented-project).
  Commit or set aside the changes, or rerun with `--update`.
- *project directory not found* — `projects/<project>/` does not exist or
  has no valid `rwv.toml`. Verify the project name.
- *`rival-integrations-enabled`* — `rwv.toml` enables two rival integrations,
  so the install hooks were not run; surfacing has happened but `.rwv-active`
  is not written. `rwv integration swap <from> <to>` keeps one of them, or
  `rwv integration set-enabled <name> false` turns one off.
- *`[integrations.<name>]` block(s) yielded no settings* — a malformed
  integration setting, so the install hooks were not run and `.rwv-active` is
  not written. Write each key the refusal lists with `rwv integration set
  <name> <key> <value>`, or remove it with `rwv integration set <name> <key>
  --unset`, then rerun.
- *project cannot be loaded* (`unparseable-project`) — `rwv.toml` holds a key
  this rwv does not take, a typo or a newer rwv's key, or `rwv.lock` is
  unreadable or written by a newer rwv. `rwv doctor --fix --drop-unknown-keys`
  removes the unknown keys; `rwv explain unparseable-project/unknown key`
  serves the page.
