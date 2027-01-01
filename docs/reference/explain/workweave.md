# rwv workweave

## Purpose

Create, delete, or list workweaves for a project. A workweave is a parallel
working directory that materializes every repo in the project's manifest
(including the project repo itself). Every `owned` and `fork` repo, and the
project repo, becomes a linked checkout (for git, `git worktree`) of the canonical weave-root
clone on the branch `{project}--{name}`; a `dependency` or `reference` repo is
checked out detached at its pin. A `reference` repo's tracked files carry no write
bit, here and in the primary: every verb that writes or moves a member's files
settles them for its role, and `rwv doctor` reports a member whose files
disagree (`rwv explain member-permissions`). A symlink at a member's slot counts as
no checkout (`rwv explain workweave-drift`) and stays: once you have moved it away,
`rwv update` or `rwv doctor --fix` makes the worktree. Each
workweave is fully
self-describing: it carries `.rwv-workweave`, recording the primary weave,
project, and parent workspace. That marker is a workweave root's only
identity file — `.rwv-active` is the primary root's project-selection
pointer, and the two are mutually exclusive.

Workweaves are the isolation primitive for concurrent work — the human works
in the primary weave while an agent works in `.workweaves/{project}--{name}/`.
They are also the landing model: `rwv land --retire` lands the workweave's
commits into the branch its record names and deletes the workweave in one step.

Bare `rwv land` from inside the workweave lands into the branch the workweave's
record names (`rwv status`, its `record:` line, or `rwv branch list`), wherever
that branch is checked out.

With no branch flag, `create` makes a feature under the minted name
`{project}--{name}` onto the branch the parent's project repo has checked out,
with that branch's mode as it stands, and prints where it lands
(`target-recorded`). The minted name is never published. It refuses before it
makes anything when that branch has no record (`target` `unrecorded`, naming
`rwv branch set-mode`) or when the parent's project repo is on a detached HEAD
and no spelling is given.

The parent is provenance only: it does not switch, and what it holds
uncommitted, `rwv.toml` and `rwv.lock` included, stays there as it is, reported.
The workweave starts from commits.

## Subcommands

### `rwv workweave create <name>`

The name is spelled bare, or as the `-w` address `<project>--<name>` of the
project the verb resolves to; both name the same workweave.

Create a new workweave for the active project, or the project `--project`
names, from the workspace the verb runs in. To fork a workweave from the one
you are in, run `create` inside it.

```
rwv workweave create <name> [--new-branch <W> | --branch <W> | --detach <rev>] [--target <T> | --declared] [--set-branch <m>=<b>]... [--set-new-branch <m>=<b>]... [--pin <m>=<rev>]... [--at <rev>] [--dir <path> | --basedir <path>] [--project <name>] [--no-materialize] [--json]
```

- `--new-branch <W>` — create `W` for the workweave as `rwv branch create`
  does: bare, a feature onto the parent's checked-out branch; `--target <T>`,
  a feature onto `T`; `--declared`, a branch whose members follow its own
  entries. A name any repo already has is refused (`name` `exists`).
- `--branch <W>` — open `W` by its record. A branch with no record is refused
  (`target` `unrecorded`): record it with `rwv branch set-mode`, then open it. A
  branch another workspace has checked out is refused (`checkout`). A branch a
  deleted workweave left is reopened with what that workweave had taken in, which
  decides whether a later rebase of its target carries it or refuses it
  (`target` `dependent lacks the tip`, `dependent checked out elsewhere`).
- `--detach <rev>` — a detached workspace at any revision, a branch another
  workspace has checked out included. Every repo sits at the pins of that
  commit's lock, and no record is written.
- `--target <T>`, `--declared` — how a created branch is used; refused with
  `--branch`.
- `--set-branch <m>=<b>`, `--set-new-branch <m>=<b>`, `--pin <m>=<rev>` — declare
  an existing (or newly created) branch `b` for member `m` in the new branch's
  first commit, as `rwv member set-branch` does; the whole remainder after the
  first `=` is the branch name. `--pin <m>=<rev>` starts the branch for the same
  member at `<rev>`, as `member set-branch --at <rev>` does; a `--pin` with no
  `--set-branch` or `--set-new-branch` for its member, or two for one member, is
  refused. Every one is judged before anything is written.
- `--at <rev>` — start a created branch at this revision. Otherwise a
  `--declared` create starts at the parent's checked-out commit, and a bare or
  `--target` create at the tip of the branch it lands into: the newer of that
  branch and its upstream as last fetched. A create that starts at that tip is
  refused while the branch and its upstream have diverged (`push-branch`
  `diverged`); `--at <T>` starts from this clone's `<T>`.
- `--dir <path>` — the exact path to place the workweave at; there is no
  default. Relative paths resolve against the directory rwv runs in, or the
  `-C`/`-w` directory. The absolute path is recorded in the project clone's workweave index, so every
  `find`-direction verb (list, delete, sync targets by bare name) resolves
  it via the registry — the workweave does not have to live under the
  default basedir to be addressable. Useful for big-disk workweaves and
  tmpfs experiments.
- `--basedir <path>` — the directory to place the workweave under for this
  invocation, in place of the recorded default: the workweave lands at
  `<path>/<project>--<name>`. Relative paths resolve as for `--dir`. Refused
  together with `--dir`, which names the workweave's own path rather than the
  directory above it.
- `--project <name>` — create the workweave for this project rather than the
  active project. Does not change `.rwv-active`.
- `--no-materialize` — skip the integration install hooks (`npm install`,
  `uv sync`, `cargo fetch`, …) in the new workweave. `rwv materialize` inside
  it runs them later.

**Placement.** Workweaves live at `<basedir>/<project>--<name>/` by default,
where `<basedir>` is recorded per-project in the workweave index the project clone keeps.
The default basedir is `<parent-of-primary>/.workweaves`; set it explicitly
with `rwv workweave set-default-create-basedir <path>`. `--basedir <path>`
replaces it for one invocation, and `--dir <path>` places the workweave at
exactly that path.

**Re-invocation.** Running an identical spelling on a clean workweave whose
`.rwv-workweave` marker matches (same primary, project and parent) returns it,
reported. Non-git state written by agents between invocations (`.runtime/`,
`.claude/`, etc.) is preserved, so this is the standard "ensure workweave
exists" path. Any difference (another branch spelling, uncommitted changes in
the workweave, another parent or no marker) is refused as `name` `taken`,
listing what differs, and changes nothing.

**A workweave whose folder is gone.** Where the folder of a recorded workweave was
deleted by hand, `rwv workweave create <name>`, with no option that says where it starts,
brings it back where it stood: each checkout on the commit and branch it was on, with
what was marked for its next commit, from what the clones still have recorded of it. What
was not marked went with the folder. If the folder was only moved, run `rwv doctor --fix` inside it
instead.

**What `create` writes:**
1. One linked checkout (for git, `git worktree`) per member repo (plus the project repo), at
   `{workweave}/{repo-path}/`: the project repo on the workweave's branch (or detached), a member of a
   feature that is `owned` or `fork` on a branch of the same name at its pin,
   and every other member detached at its pin. A branch of the chosen name
   that any repo already has is refused as `name` `exists`.
2. A copy of every rwv-owned generated file the source workspace has accepted
   — its lockfiles (carried when the workweave starts at the parent's checked-out commit: `--declared`, or `--at` that commit), plus the `.rwv-owned-digests` record attesting them. These
   are gitignore-eligible, so the worktrees above arrive without them, and
   re-running the ecosystem generator here would resolve against a registry
   that has moved since the source resolved: the new workweave would hold a
   different dependency set than the workspace it forked from, with both
   reading clean. Copying is what makes a build in the workweave and a build
   at the source measure the same tree.
3. `workweave:` artifacts from `rwv.toml` — `copy:` entries are deep-copied over what the
   checkout or a hook put there, and never through a link (a link at the path
   or above it stays, and the create names it and goes on), nor over a file a
   checkout tracks, which is as its commit has it;
   `link:` entries are absolute symlinks pointing at the source root.
4. `.rwv-workweave` marker recording `{primary, project, parent}`. `parent`
   is the workspace the verb ran in: provenance, read by `rwv status --json
   .parent` and by child adoption, and not where `rwv land` lands. No
   `.rwv-active` is written beside it: selection is primary-only, and a
   workweave's project is fixed here at creation.
5. Integration activation: surfaces symlinks, runs the install hooks in the
   new workweave unless `--no-materialize` is passed, then reports a missing
   or drifted integration file as a warning naming `rwv doctor --fix`; it
   authors none.
   A hook whose tool is not on `PATH` is skipped with a `tool-missing`
   warning. A hook that fails leaves the workweave created and registered,
   reports the failure as a skipped effect naming `rwv materialize`, which
   finishes it once the cause is fixed, and `rwv integration set <name>
   install false`, which stops the hook running, and the create exits `0`.
   Under `--hook-mode`, and for the `WorktreeCreate` request `--claude-hook`
   handles, the agent runtime is waiting for the workweave: the create prints
   the path as usual.
   A clone's record of a deleted checkout in the place of one to be made goes
   first, with what only it holds in a restore point. Where one is locked, holds a
   stopped operation or does not read, the create refuses before it writes
   anything (`workweave-drift`), naming each and what ends it.
6. An entry in the project clone's workweave index recording the workweave's
   absolute path and the workspace it was forked from. The index is kept in the
   directory the clone shares with its worktrees, outside the working tree, so
   nothing is added to the project repo's ignore surface.

### `rwv workweave set-link [<path>...]` and `set-copy [<path>...]`

Write the `[workweave]` `link` or `copy` list of the project's `rwv.toml`: the
gitignored paths, relative to the weave root, that `create` links or copies
from the workspace a new workweave is made from. The list becomes exactly the
paths named; naming none clears it. Commits only this change, in a project
repo on no branch too, and writes all of it or none. Takes `--project <name>`.

### `rwv workweave set-disposable [<path>...]`

Writes the `[workweave]` `disposable` list of the project's
`rwv.toml`: the paths, relative to the weave root, that deleting a workweave
removes without asking though rwv did not make them. The list becomes exactly
the paths named; naming none clears it.

Commits only this change and takes `--project <name>`. No setting removes every
other entry: `--discard-unrecognized` asks for that on each run. A
`discard-unrecognized` key an earlier release wrote in `[workweave]` is
removed by `rwv doctor --migrate`.

### `rwv workweave set-default-create-basedir <path>`

Record the default basedir for the project — the directory `create` places
new workweaves under. Writes the `basedir` of the project clone's workweave
index. Absolute paths are used as-is;
relative paths resolve against the directory rwv runs in (or the `-C`/`-w`
directory). Existing entries in the
registry are preserved. Per-workweave `--dir` and `--basedir` on `create` are
unaffected. Takes `--project <name>` to record it for another project.

The recorded basedir is an explicit, audit-visible act, not ambient
process state: it lives in a file the operator can read, not in a shell
environment.

### `rwv workweave delete <name>`

The name is spelled bare, or as the `-w` address `<project>--<name>` of the
project the verb resolves to; another project's address is refused
(`unrenderable-name`).

Delete a workweave, and apply the deletion rule to its branches.

```
rwv workweave delete <name> [--discard-uncommitted] [--discard-unlanded] [--discard-unpublished] [--discard-unrecognized] [--delete-remote] [--delete-remote-unlanded <repo>]... [--json] [--project <name>]
```

Everything that would go is judged first, and either all of it is judged clear or
nothing is changed. The delete refuses if:

- A checkout, a manifest member's or not, holds an **edit** (`edits` `dirty`): a
  changed or untracked file, one the VCS was told not to look at included
  (git: marked skip-worktree or assume-unchanged), and a line you wrote in your
  part of a file rwv shares with you. What rwv or an enabled integration
  generated is no edit: where such a file differs from its commit (a `Cargo.lock` a
  build changed), it is kept as a restore point and the delete goes on. Files a
  branch moved from elsewhere left behind are no edits either; the commit they
  stand at is kept where the branch no longer has it.
- A checkout's HEAD is detached holding **commits no branch reaches**
  (`alignment` `detached with unpushed commits`).
- A checkout is **stopped mid-operation** (a rebase,
  merge, cherry-pick or bisect), or the workspace records an operation (`edits`
  `mid-operation`). No discard flag lifts it: the operation's own continue, or
  `rwv abort`, ends it. An operation whose project checkout directory is gone
  is ended by this delete, since abort cannot restore it; a member stopped in
  its own rebase still refuses. The delete also lets go of the claim that
  landing held on its target, so the next landing into that branch, and a push
  or switch of it, run.
- A checkout is **locked** (`locked-checkout`), its folder there or gone. The
  refusal prints the line that unlocks it.
- One checkout's **folder is gone** while the workweave stands, and its clone
  still has something for it (`workweave-drift`). The refusal prints a line that
  brings the folder back, and one that says it is meant to be gone, which keeps
  what the clone's record holds as a restore point. Where the whole workweave's
  folder is gone, this delete says so by itself. An operation of your own
  stopped in that record refuses either way, with the lines that go on with it
  and the one that drops it; one that rwv stopped goes with the workweave.
- A repository nested in a checkout (a submodule's, or one somebody cloned or
  made inside it, in an ignored directory too), or in an entry at the
  workweave's root, one declared disposable too, **holds what no remote is
  confirmed to have**, edits and untracked files included
  (`dropped-repo-has-unique-commits`), or a remote does not answer
  (`remotes-unconfirmed`). Commit and push it, move the repository out, or pass
  `--discard-unpublished`. The refusal names each repository in one line, with
  the branches, tags, edits set aside and edits only it holds, the first few files by
  name. A remote that is a directory of this machine counts only while a
  repository stands there that the delete does not remove too. A repository
  that only ever fetched, from a server, is not asked about.
- A **full clone, a checkout of another clone or a link stands in a checkout's
  place** (`standalone-in-workweave`), whatever is in it. No flag lets it go: move
  it out of the workweave, then run the line the refusal prints, which ends the
  delete.
- A **folder cannot be listed**, or is another user's that you cannot empty
  (`unremovable-entries`). For one of your own the refusal prints the `chmod`
  line.
- Something that would go **does not read** (`unreadable-status`). No flag lets it
  go; it is named, to be mended or moved out.
- The workweave holds, outside its checkouts, entries nothing declares disposable
  (`unrecognized-root-entries`): at its root, beside a member, or in `projects/`
  beside the project, a full clone that no `rwv.toml` names included. Disposable
  by declaration alone: rwv's own files, the paths an enabled integration that governs a member generates at the root
  (cargo's `target`, `node_modules`, `.venv`), the links the `[workweave]` `link` entries made, `copy`
  entries nobody changed, and the `disposable` list. A
  directory that holds no file goes too, and the `.DS_Store` file that macOS
  writes in a folder its Finder shows. The refusal lists the rest, and the
  repositories in them with what only those hold. `--discard-unrecognized` removes
  them, with no backup, for that run.

Then all of it goes in one step, or none of it: the checkouts with their
registrations, the workweave directory, the branches that landed, the record and the
entry in the list of workweaves. A workweave made from this one gets its parent in the same step. A
delete that is cut short, by Ctrl-C, a kill or a closed terminal, is taken back by the
next `rwv` command that writes in the weave, with every file at its place again, and the
output has the line that deletes it after all. Only where all of it had gone already and
its files were being deleted is it carried through.
What somebody saves there while it runs is not lost: before anything went it is
judged like the rest, or, with `--discard-unpublished` or `--discard-unrecognized`,
has the delete stop and print its line again. Later, the checkout or folder it is in
stays and is named (`left` in `--json`), with exit status `3`; the folder is
no workweave any more then. What goes and is kept nowhere is named: how many
ignored files went with a checkout and the first few of them, each repository that
went, the hooks and settings a clone was set up with, and what git was told for one
checkout alone. A link at the root goes, named with where it led; what it leads to
stays.

The workweave's own branches are the rule's: the branch
the workweave is aligned for, when its record is a feature, and the branch of
that name in each member that lists it.

**The deletion rule.** The project branch, and in each member the branch of the
same name that no live weave branch declares, belong to the workweave. Members
are judged first. A local branch that belongs is deleted when:

1. every commit on it is reached by the branch it lands into, or that
   branch's remote-tracking branch (the project branch the record names as the
   target; in a member, its branch for that target, or any branch the target's
   history declared for it);
2. no live lock pins a commit that only it reaches, outside the workweave
   branch's own lock;
3. for the project branch, its published copy has landed too, and no member
   branch that belongs survives.

Otherwise it survives, with its record. Each survivor is reported with its
reason: `unlanded`, `pinned`, `dependents` (a branch whose record lands into
it), `checked-out` (in another workspace), `open-head`, `members`, `unread` or
`unconfirmed`. Remotes are asked only where a branch has not landed as last
fetched, and only those these branches have an upstream or a push branch on. A
declared branch never belongs, so `main` and a release line's member branches
are never touched. When anything survives the exit status is **3**, and
`--json` lists what survived and why.

**`--discard-unpublished`** waives the nested-repository refusal for all of them
at once, naming what goes, commits and edits alike. Those go for good: no
restore point is kept, since it would go with the
repository. What appears in one after it was judged refuses.

**`--discard-uncommitted`** waives the `edits` `dirty` refusal; **`--discard-unlanded`**
waives the detached-commits refusal and lifts clause 1 for every branch of the
workweave, deleting a branch that has not landed. Neither discards for good.
Before anything is removed each keeps what it consents to losing as a restore point
(`rwv restore-point list`): the edits as a commit on the checkout's HEAD (untracked
files included, ignored ones not), the commits a detached HEAD holds, and the
tip of each unlanded branch. A restore point that cannot be written stops the delete
with nothing changed. The report lists what was discarded by kind: edits,
detached commits, unlanded branches. Under each of the first two is the command that
brings it back: edits into the checkout of the workspace it is typed for, the primary's
as printed, and a commit onto a branch you name.

**`--delete-remote`** also deletes each push branch of what belongs that has
landed on the target's remote-tracking branch, its upstream. **`--delete-remote-unlanded
<repo>`**, one repo per occurrence and needing `--discard-unlanded`, also
deletes that repo's push branch whether or not it landed, an open pull request's
head included, after keeping its tip as a restore point, and keeps one (`pinned`)
while a published lock pins a commit no other remote-tracking branch reaches.
A push branch of any other
repo that has not landed is kept. Push branches go after everything here, each only
from the tip it was judged at: one someone pushed to since, or whose remote
does not take the delete, is left there (`unconfirmed`, the answer listed), and the
record with it, until the `rwv branch delete` line printed for it has run. A declared-mode project
branch's push branch is deleted by `--delete-remote` once landed and never by
`--delete-remote-unlanded`.

**Records.** An entry on the records branch whose branch is gone locally and
from every remote, with no workspace of this machine aligned for it, is dropped
in the same write.

**Child adoption.** Before the workweave is destroyed, any living child
workweave that records it as `parent:` is re-pointed to the retiree's OWN
recorded parent (the grandparent; falls back to `primary`, which always
exists). One loud line is printed per child:
`adopted child workweave <name>: parent now <path>`. Branch names are NOT
rewritten, which is exactly why consumers must read the parent from the marker
or `rwv status --json .parent`, never from the branch name. The same adoption
step runs on `rwv land --retire`, which applies the same rule to the
retiring workweave's branches.

### `rwv workweave list [--json] [--project <name>]`

List existing workweaves for the project: each one's name and the absolute
path of the directory it is in, one per line.

## Invocation

```
rwv workweave create <name> [--new-branch <W> | --branch <W> | --detach <rev>] [--target <T> | --declared] [--at <rev>] [--dir <path> | --basedir <path>] [--project <name>] [--no-materialize]
rwv workweave delete <name> [--discard-uncommitted] [--discard-unlanded] [--discard-unpublished] [--discard-unrecognized] [--delete-remote] [--delete-remote-unlanded <repo>]... [--json] [--project <name>]
rwv workweave list [--json] [--project <name>]
rwv workweave set-default-create-basedir <path> [--project <name>]
rwv workweave set-link [<path>...] [--project <name>]
rwv workweave set-copy [<path>...] [--project <name>]
rwv workweave set-disposable [<path>...] [--project <name>]
rwv workweave --hook-mode create <name> [...]
rwv workweave --claude-hook
```

The project is chosen as for any verb: `--project`, else the project the
workweave you are in belongs to, else the active project (`.rwv-active`).
`--hook-mode` makes `create` print only the new workweave's path to stdout.
`--claude-hook` reads a Claude Code hook payload from stdin and runs the
`WorktreeCreate` or `WorktreeRemove` request it names: a bare `create` or
`delete` for the project the payload's directory resolves to.

Run `rwv workweave --help` for the full clap surface.

## Output

`create` — one line to stdout on success, `workweave <name>: <absolute path>`
(only the path when `--hook-mode` is set). With `--json` it emits one envelope
instead, `{ "$schema": ..., "project": ..., "workweave": "<project>--<name>",
"name": ..., "path": ..., "branch": ..., "placements": [...] }`, where `path` is
the directory to enter, `branch` is the branch its project repo is on (`null`
when detached), and `placements` holds one record per checkout whose files the
create placed, each member's and each submodule's checked out with it: `path`,
`absolute_path` (the checkout the files are in), and `files` (`reflinked`,
`hardlinked`, `written`). `--json` with `--hook-mode` is refused
(`inapplicable-flag`). The schema is
`docs/reference/schemas/workweave-create.json`. Progress and warnings go to
stderr, and so does the output of the install hooks' tools, so that line is
the only thing on stdout. On stderr, one line totals how the members' files were
placed: `files of <n> member(s): <n> reflinked, <n> hardlinked, <n> written`.
With `--no-materialize`, where an install hook would have run, it says so in
one line: `[skipped] core: the install hooks did not run (--no-materialize);
`rwv materialize` runs them`.

`delete` — what the rule did, one line each: `deleted <repo> <branch>
(<site>): <because>` for a branch it deleted, `left: <repo> <branch>: <reason>`
(on stderr, with the commits or locks behind it) for a survivor, and the
restore points and discards by kind on stderr. With `--json` it emits one envelope,
whose `discarded` object lists `edits` and `detached_commits`, each with that
command as `back`, and `unlanded_branches`, and whose `deleted`, `survivors` and `published` arrays carry
the rest. `published` lists the push branches left on their remotes, for the
operator to delete; on stderr each is a `published: <path>: <remote>'s copy of
<branch> ...` line with its standing (`landed`, `equivalent`, `unlanded`) and the
`choices:` that follow it (`rwv branch delete <branch> --target <T>
--delete-remote`, `--discard-unlanded --delete-remote-unlanded <repo>`, `rwv
push`):

Schema:

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.4/docs/reference/schemas/workweave.json (`rwv explain workweave --schema` prints it in full)

`list` — one workweave per line to stdout: its name, a tab, and its absolute
path. With `--json` it emits one envelope whose `workweaves` array carries each
workweave's `name`, `path` and `branch` (the branch its project repo is on,
null when that repo is detached or cannot be read):

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.4/docs/reference/schemas/workweave-list.json (`rwv explain workweave --schema` prints it in full)

## Exit codes

- `0` — operation completed successfully.
- `3` — `delete` removed the workweave and the deletion rule kept at least one
  branch; the output lists each and why.
- non-zero — operation failed; see stderr for details. For `create`, a failed
  install hook is not a failure: the workweave is created and kept, and the
  create exits `0`.

## Examples

Create a workweave for the active project:

```
rwv workweave create my-feature
```

Create one for the `foundations` project while another is active:

```
rwv workweave create my-feature --project foundations
```

Create a workweave forked from a peer workweave (useful for stacked work) by
running `create` inside the peer:

```
cd ../.workweaves/foundations--my-feature
rwv workweave create child-feature
```

Open a published branch in a workweave, or look at one another workspace has
checked out:

```
rwv workweave create review --branch feat-x
rwv workweave create look --detach feat-x
```

Land work and clean up in one step (from inside the workweave):

```
rwv land --retire
```

Delete a workweave whose work has already landed:

```
rwv workweave delete my-feature --project foundations
```

Delete a workweave regardless of state, keeping a restore point of what is discarded,
and its landed push branches too:

```
rwv workweave delete my-feature --project foundations --discard-uncommitted --discard-unlanded --delete-remote
```

List all workweaves for a project:

```
rwv workweave list --project foundations
```

## Common errors

- *workweave has uncommitted changes; refusing to delete without
  --discard-uncommitted* — list the named paths; commit or discard the changes,
  or pass the flag to discard them. A checkout stopped mid-operation is refused
  whatever flag is passed: continue or `rwv abort` it.
- *alignment: detached with unpushed commits* — a checkout's detached HEAD
  holds commits no branch reaches. Keep them on a branch, or pass
  `--discard-unlanded` to keep them as a restore point and remove the workweave.
- *left: ... unlanded* — the workweave is gone and a branch of it holds commits
  the branch it lands into does not reach. Land them, or run `rwv branch delete
  <branch> --discard-unlanded` to keep them as a restore point and delete the branch.
- *name taken* — the workweave exists and is not what this spelling would
  make: uncommitted changes in it, another parent or branch, or no marker. The
  line lists what differs; nothing changed.
- *workweave created at …; only its install hooks did not complete* — the
  install hooks could not be run at all, for example over a malformed
  `[integrations.<name>]` setting. The workweave is usable; fix the cause the
  error names, then run `rwv materialize` inside it.
