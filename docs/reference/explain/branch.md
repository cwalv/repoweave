# rwv branch

## Purpose

Create a **weave branch**, record how one is used or how it accepts landings,
list the weave branches with their records, rename one, and delete one. A weave branch is a branch of the project repo that
carries `rwv.toml` and `rwv.lock`.

A branch's **record** is one of two modes:

- **`feature`** — work onto a **target** branch. A feature's `owned` and `fork`
  members sit on branches named after it, and it lands into its target. The
  record also keeps `as`, the target's own mode when the record was written.
- **`declared`** — members sit on the branches the branch's `rwv.toml` entries
  declare. The branch a fresh clone checks out starts as `declared`.

Records are kept on a branch of the project repo of their own, which has no
working tree and no history in common with any weave branch, so a record is
written without touching a checkout and travels with the repo. Every verb that
aligns members, locks, lands or publishes reads the checked-out branch's record
and refuses a branch that has none, naming `rwv fetch` (the record may be
published but not yet fetched) and `rwv branch set-mode` (say how the branch is
used). Nothing falls back to `declared`.

`rwv init` and `rwv clone` record the branch they leave checked out as
`declared`, and a bare `rwv workweave create` records the new workweave's branch
as a feature onto the branch the workspace it was made from has checked out.

### `create`

Creates `<W>`, writes its record, and switches the workspace to it: the project
repo moves as the VCS's own branch creation moves it, carrying uncommitted
edits, and the members are aligned.

- A bare `rwv branch create <W>` is a **feature** onto the checked-out branch,
  which must have a record that reads (`target` `unrecorded` otherwise: a
  branch is not opened by guess). `--target <T>` makes it a feature onto `<T>`,
  which needs a record of its own; `<T>`'s mode is stored as `as`.
  `--declared` makes it `declared`: its members follow the branches its own
  `rwv.toml` entries declare, and no member gets a branch of its name.
- `<W>` starts at `--at <rev>`; else a `--declared` create starts at the
  checked-out commit, and a bare create or `--target` at the tip of the branch
  it lands into (a bare create's is the checked-out one): the newer of that
  branch and its upstream as last fetched. Members start at the
  pins of that commit's lock. A feature's `owned` and `fork` members get
  branches `<W>` at their pins.
- From a detached project repo a spelling is required (`--target` or
  `--declared`) and `<W>` starts at its HEAD, so the project repo ends on a
  branch and nothing it held is left behind.
- An uncommitted `rwv.toml` is carried to the new branch; so is an uncommitted
  `rwv.lock` where `<W>` starts at the checked-out commit. Where it starts
  elsewhere, an uncommitted `rwv.lock` is refused (`edits`, naming `rwv lock
  --commit`) and edits the move would overwrite are refused (`edits`).
- Each `--set-branch <m>=<b>` declares the existing branch `<b>` for
  member `<m>`, and each `--set-new-branch` creates `<b>` and declares it, with
  the steps of `rwv member set-branch [--new]`, in `<W>`'s first commit, so no
  relock runs between them. The whole remainder after the first `=` is the
  branch name, and `--pin <m>=<rev>` starts the branch for the same member at
  `<rev>`; a `--pin` with no flag naming its member, or two for one member, is
  refused. Every one is judged before anything is written.
- A create that starts at `<T>`'s tip is refused while `<T>` and its upstream
  have diverged (`push-branch` `diverged`, the unpushed commits listed), naming
  `--at <T>` to start from this clone's `<T>`.
- A name that any repo of the workspace has, locally or on a remote as last
  fetched, is refused (`name` `exists`), as is the records branch's name or one
  below it (`name` `reserved`), a feature name a live weave branch declares for a
  member (`name` `declared`) and one another project's feature uses for a member
  both list (`name` `feature`). A record whose branch exists nowhere is
  replaced, reported.
- A feature's record prints where it lands (`target-recorded`), as `set-mode`
  does.
- Every repo is judged before anything is written. The record, the project's
  branch and the members' then come together: all of them or none. If it's
  killed in the middle, the next `rwv` command that writes there finishes it or
  takes it back, and says so. In a workweave, a pin that no clone here has is
  fetched before that, and refuses the create where nobody gives it.
- A generated file with a change in it that the new branch has otherwise is kept
  in a restore point first, which the output names. A new file of yours that git
  ignores and `<W>` tracks refuses the create, and so does one outside the
  folders of a sparse checkout.
- The contents of files that `<W>` changes and a partial clone lacks are fetched
  before anything is written. Where they don't come, the create is refused with
  what git said.
- A member whose declared branch takes in from a branch of another name stays
  where it is and is named; the rest is done, and the exit is 3.
- A primary fetches no pin: a member whose clone lacks its pin stays where it is
  and is named with the line that fetches it; the rest is done, and the exit is 3.
- The entries that `--set-branch`, `--set-new-branch` and `--pin` give, and a
  member with no checkout yet, follow once the branch is there: what stopped
  then is completed by `rwv member set-branch` and `rwv update`.

### `set-mode`

Writes the record of `<W>` (the project repo's checked-out branch when no
branch is named). Where this workspace has `<W>` checked out, its members
go where the new record has them, as `rwv update` aligns them, together with the
record: a kill leaves both or neither, once the next `rwv` command that writes
there has ended it. A member that can't go, for an edit or a commit of its own,
stays, is named, and the exit status is 3; `rwv update` puts it there once that is
out of the way. Another workspace on `<W>` is not touched.
`<W>` must exist locally or on a remote as last fetched.

- `feature` needs `--target <T>`, which must itself have a record that reads as
  one value; its mode is stored as `as`. A `--target` whose chain of targets
  returns to `<W>`, `<W>` itself included, is refused as `target` `cycle`.
  A feature whose `owned` or `fork` member has a branch of its name that a
  live weave branch declares is refused as `name` `declared`, and one another
  project's feature of that name uses for a member both list as `name`
  `feature`.
- `declared` takes no `--target`.
- Where `<W>` lands into a feature, recording it as landing into another
  branch, or as declared, is refused as `target` `holds unlanded work` while
  `<W>` holds commits of that feature that neither the feature's own target
  nor the new target holds: the feature's landing rebases them, and a record
  moves no commit, so `<W>` would be left on the old copies. The refusal
  offers `rwv land` in `<W>`'s workspace, and, once `<W>` has landed there,
  `rwv land --retire`. Once the feature has landed them, the change runs.
- Declaring `<W>` is refused as `target` `dependents` where a branch landing
  into `<W>` holds commits of `<W>` that `<W>`'s own target lacks.
- Recording a feature prints where it lands (`target-recorded`), `<W> lands into <T>`,
  and, where `<T>` is declared, the members whose entry in `<W>` differs from
  `<T>`'s.
  When `<T>` is a feature recording no top-level `history`, a further line says so
  and names the root of its chain and what that records: a landing or sync that needs
  more than a fast-forward refuses until `--history <h>` is given for the run.
- When `<W>`'s mode changes, each feature that targets `<W>` and recorded its
  mode differently is listed: its record keeps the old `as`, so it refuses to
  land until it is rebound with `rwv branch set-mode <dependent> feature
  --target <W>`.

A record settles a conflict too: a branch two writers recorded differently
holds both values, reads as `target` `conflict`, and `set-mode` writes the one
you choose. An entry that does not read (a hand commit, or a field a later rwv
writes) reads as `target` `unreadable` for that branch alone, naming the rwv
release that wrote it; `set-mode` rewrites it. The records of other branches
read as usual.

The records branch's own name, and every name below it, is not a weave branch's:
`set-mode` refuses it as `name` `reserved`.

### `set-history`

Writes the checked-out branch's `history` in its `rwv.toml`: the top-level
setting, or with `--repo <m>` that member's own, which overrides the top-level
one for it. `--unset` removes the key, and a member's then follows the
top-level one. `linear`, `merge` and `ff-only` are the values; none is the
default, and nothing else writes one. `--repo projects/<p>`, this project's
repo, names the top-level setting.

The change is committed alone, leaving any other edit to `rwv.toml`, and to
the project repo's other tracked files, uncommitted and named. A value the
file already holds is committed where the commit lacks it, so a hand edit is
finished by running it, and a different value typed there and not committed
gives way to the one named, which the output says. It refuses, writing nothing,
an operation in progress; a member the manifest does not list is
`repo-not-in-manifest`. A project repo on no branch, or on a branch with no
record, is committed on as it stands, and the output says that no branch leads
to that commit. All of the change is written, or none of it.

### `list`

One line per weave branch, local or only on a remote as last fetched, marking
the checked-out one with `*`: the branch, then its record (`declared`, `feature
onto <T>, a <mode> branch`, `unrecorded`, `conflict`, `unreadable`, `cycle`).

- `[unpublished]` — no remote's records, as last fetched, hold this entry. A
  record travels with a push of its branch.
- `[target gone]` — the target exists nowhere, local or remote.
- `[remote only]` — the branch exists only on a remote.

`list` reads refs as last fetched and writes nothing: the records of the
remotes it knows are merged in memory, not into the local records branch.

### `rename`

Renames the project repo's checked-out branch to `<new>`. The branch's record,
the member entries the workspace last aligned it by, the record of every branch
that lands into it (its `target` becomes `<new>`) and the workspace's aligned
branch move with it, in one commit of the records branch, and no entry is left
under the old name. A record that lands into the branch is published, like any
record, by a push of that branch (`rwv push --branch <dependent>`). In a feature
the same-named branch of each `owned` and `fork` member that has one is renamed
too; a declared-mode project branch's members sit on the branches `rwv.toml`
declares and are not touched.

A member branch of the old name that some live weave branch declares is not the
feature's: it is never renamed and stays where it stands. The member's branch
`<new>` starts at its tip instead, and the member's checkout here moves onto it,
reported as `branched <repo>: <new> starts at <old>` with the declaring
branches. This is how a feature whose name became declared (`name` `declared`)
takes another name.

Each renamed branch stops taking in from the remote branch it did. Every old
remote branch is reported on stderr as `left: <repo> <old>: <remote> still has
it`, with the `rwv branch delete <old> --target <new> --delete-remote` that
deletes it once it has landed on `<new>`.

A declared-mode project branch is protected against rewrites only: it can be
renamed. A rename made on the forge (the project's `main` renamed `trunk` on the
remote) is taken up with `rwv branch rename trunk --adopt`.

- `--adopt` takes up a branch a remote already has under `<new>`: each renamed
  branch whose push target has `<new>` takes in from it, and the project branch
  must have one (`name` `no-such-branch` otherwise). Where the two have
  diverged the rename is refused (`push-branch` `diverged`, the unpushed
  commits listed), changing nothing. Without `--adopt` a `<new>` a remote has,
  as last fetched, is refused.
- The record that moves is the old branch's; where it has none and `<new>`
  has one, a run that stopped partway left it there and is completed. A
  `<new>` that already holds a record of another value is never overwritten:
  it is refused as `name` `exists`, or with `--adopt` as `target` `differs`
  listing both values. An equal record is fine.

Refused, before anything changes, each as its own line: `<old>` with no record
that reads (`target` `unrecorded`, `conflict`, `unreadable`), a record that
lands into it and does not read, a `<new>`
that exists as a local branch of a repo the rename moves or on a remote without
`--adopt` (`name` `exists`), a feature's `<new>` that a live weave branch
declares for a member (`name` `declared`) or that another project's feature uses
for a member both list (`name` `feature`), the records branch's name (`name`
`reserved`), and a branch checked out in another workspace (`checkout`).

The writes are ordered so that a run which stopped partway is a state the same
command, run again, completes: members first, then the record, then the project
branch.

### `delete`

Deletes `<W>` and the branches that belong to it, by the deletion rule. `<W>`
may exist only on a remote, as last fetched. What belongs to `<W>` is the
project branch `<W>` and, in each member `<W>`'s `rwv.toml` lists, the branch of
the same name that no live weave branch declares: a declared branch never
belongs, so `main` and a release line's member branches are never touched.

A branch that belongs is deleted when everything on it has landed on the branch
`<W>` lands into (the record's target, or `--target <T>`, which a branch that
is not a feature needs), when no live lock pins a commit that only it reaches,
and, for the project branch, when its published copy has landed or holds no
change that branch does not carry, and no member branch that belongs survives. Members are judged first. Otherwise it survives
with its record, reported with its reason: `unlanded`, `pinned`, `open-head`,
`members`, `dependents` (another branch lands into it; the line that retargets
that one is printed), `checked-out` (a checkout is on it, named), `unread` or
`unconfirmed`. The exit status is then **3**, and `--json` lists each survivor
and why. A branch is a target's: `<T>` needs a record that reads
(`target` `unrecorded` otherwise).

A `<W>` that is not a feature is refused with no `--target` (`target` `no
target`), before anything changes. A `<W>` that no repo has a branch of, and
that is only recorded, loses its record, whatever that says.

- A declared line that is being given up unlanded is recorded as a feature
  first, `rwv branch set-mode <W> feature --target <T>`, which makes it an
  ordinary branch; `rwv branch delete <W> --discard-unlanded
  --delete-remote-unlanded projects/<name>` then deletes it and its published
  copy, a restore point keeping what it held. The `open-head` survivor a plain delete
  leaves and the `protected` `declared mode` refusal print both lines.
- `--discard-unlanded` also deletes a branch that has not landed, after keeping
  its tip as a restore point (`rwv restore-point list`). It lifts the landed clause and no
  other: a pinned branch still survives.
- `--delete-remote` also deletes each push branch of what belongs that has
  landed on the target's remote-tracking branch: its upstream, never another
  remote's branch of that name.
- `--delete-remote-unlanded <repo>`, one repo per occurrence and needing
  `--discard-unlanded`, also deletes that repo's push branch whether or not it
  landed (a pull request's head included), after keeping its tip as a restore point.
  The repo is its workspace-relative path, or `projects/<name>` for the project
  repo. It never deletes the push branch of a declared-mode project branch,
  and keeps one (`pinned`) while a published lock pins a commit no other
  remote-tracking branch reaches. A branch is never landed on a branch of its
  own name.

What has landed here as last fetched is deleted offline too. Where something
has not, or a push branch is to go, the remotes these branches have an upstream
or a push branch on are first asked where they have it, and what it lands into.
The copy here of a branch a remote has moved is brought up to it; the copy of
`<W>` goes with `<W>` where the remote has it no more, and no other branch's
does. A remote that does not answer is named beside what stays.

What goes here goes in one step in all repos, with its settings and its record,
or nothing goes. Then the push branches go at their remotes, the members' first
and the project's only once theirs have gone, each only from the tip it was judged
at. Where a remote does not take one (`unconfirmed`, its answer listed), or somebody
pushed meanwhile, the branch stays at that remote though it is gone here, and
the record stays with it. The line printed deletes it once the remote takes it,
judged by what the remote has by then: a commit that came since keeps it.

The record goes with the branch, unless something of it stays, a remote still has a
copy of it or a workspace of this machine is aligned for it. A push branch
`--delete-remote` was to delete and that has not landed keeps it too. Records of other branches stay;
`rwv doctor` lists those whose branch exists nowhere, and `--fix` drops them.
An entry is a file at the branch's name, so a stale `a` blocks recording `a/b`.

## Invocation

```
rwv branch create <W> [--target <T> | --declared] [--set-branch <m>=<b>]... [--set-new-branch <m>=<b>]... [--pin <m>=<rev>]... [--at <rev>] [--project <name>]
rwv branch set-mode [<W>] <feature|declared> [--target <T>] [--project <name>]
rwv branch set-history <linear|merge|ff-only|--unset> [--repo <m>] [--project <name>]
rwv branch list [--json] [--project <name>]
rwv branch rename <new> [--adopt] [--project <name>]
rwv branch delete <W> [--target <T>] [--discard-unlanded] [--delete-remote] [--delete-remote-unlanded <repo>]... [--json] [--project <name>]
```

- `<W>` and the mode are positional; the mode is always the last word, so a
  branch named `declared` is still a branch when two words are given.
- `--project <name>` acts on that project instead of the active one (does not
  change `.rwv-active`).

Run `rwv branch --help` for the full clap surface.

## Output

`create` prints `created <W> at <rev>: <record>`, the `target-recorded` lines, and
the alignment `update` reports under the `rwv branch create` prefix.
`set-mode` prints `<W>: <was> -> <now>` when it replaces a differing record,
`<W> is <record>` when there was none, and `<W> is already <record>; nothing to
change` for an identical one, which writes and commits nothing; a record it
wrote is followed by any `target-recorded` lines, and every run by the
dependent lines. `set-history` prints `<repo>: history <old> -> <new>`,
`projects/<p>` naming the top-level setting, or that nothing changed. `list` prints one line per branch, or `no weave branches`.
`rename` prints `renamed <repo>: <old> -> <new>` for each branch it renamed,
`moved the record of <old> to <new>: <record>`, `retargeted <dependent>` for
each record that lands into it and `adopted <repo>: <new> takes in from
<remote>/<new>` for each branch `--adopt` linked; each old remote branch is
`left: <repo> <old>: <remote> still has it` on stderr. `delete` prints `deleted <repo> <branch> (<site>): <because>` for each branch it
deleted and `dropped the record of <branch>` for each record it dropped; each
survivor is `left: <repo> <branch>: <reason>` on stderr, `(<site>)` after the branch
where that is a remote's, with what the reason rests on beneath it.

Every branch verb takes `--json` and emits one envelope on standard output,
its text lines going to standard error instead; a refusal is the `refused`
envelope every verb prints. The list's:

Schema:

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.4/docs/reference/schemas/branch.json (`rwv explain branch --schema` prints it in full)

The delete's carries `branch`, `landed_on` (absent where only a record went), `deleted` (`path`, `branch`, `site`,
`because` and the `restore_point` kept first, when there was one), `survivors` (`path`,
`branch`, `site`, `reason`, `detail`), `published` (the push branches left on their
remotes, for the operator to delete) and `records_dropped`. On stderr each
published branch is a `published: <path>: <remote>'s copy of <branch> ...` line
with its standing (`landed`, `equivalent`, `unlanded`), followed by the
`choices:` for it (`rwv branch delete <W> --target <T> --delete-remote`,
`--discard-unlanded --delete-remote-unlanded <repo>`, `rwv push`):

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.4/docs/reference/schemas/branch-delete.json (`rwv explain branch --schema` prints it in full)

The create's carries `branch`, the `record` written (`mode`, and for a feature
`target_branch` and `as`) and `at`, the commit the branch starts at:

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.4/docs/reference/schemas/branch-create.json (`rwv explain branch --schema` prints it in full)

The set-mode's carries `branch`, `was`, the record it held before (`null` for
none), and `record`, the record it holds now:

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.4/docs/reference/schemas/branch-set-mode.json (`rwv explain branch --schema` prints it in full)

The rename's carries `from`, `to`, the `record` it moved, `retargeted`, the
branches whose records now land into the new name, and `left`, each `path` and
`remote` still holding the old name:

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.4/docs/reference/schemas/branch-rename.json (`rwv explain branch --schema` prints it in full)

The set-history's carries `key` (`projects/<p>` for the top-level setting),
`was` and `history`, each `null` for no setting, and `committed`:

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.4/docs/reference/schemas/branch-set-history.json (`rwv explain branch --schema` prints it in full)

## Exit codes

- `0` — the branch was created, the record was written (or already held), the listing printed, the
  rename done, or `delete` deleted everything that belongs to the branch.
- `3` — `delete` finished and the rule kept at least one branch, or a remote did;
  the output lists each and why. Or, in a workweave, `create` made the branch and a member has
  something else in the place of its checkout, as `rwv explain update` lists. Or
  `create` or `set-mode` did its work and a member stays where it was, named with why.
- non-zero — a refusal (`target`, `name`, `checkout`) or a branch the verb could
  not read.

## Examples

Start a feature onto the checked-out branch, in the workspace you are in:

```
rwv branch create feat-x
```

Cut a release line from `main`, whose members keep following their declared
branches:

```
rwv branch create stable --declared --at v1.4.0
```

Say that a branch made by hand is the project's trunk:

```
rwv branch set-mode main declared
```

Say that a branch is a feature that lands into `main`:

```
rwv branch set-mode feat-x feature --target main
```

See every weave branch and how it is used:

```
rwv branch list
```

Give a workweave made without a branch its real name:

```
rwv branch rename fix-123
```

Take up a rename made on the forge, in a workspace on the old name:

```
rwv branch rename trunk --adopt
```

Delete a feature once it has landed, with its member branches:

```
rwv branch delete feat-x
```

Delete one that was merged elsewhere (a squash, say), keeping a restore point, and its
published branches too:

```
rwv branch delete feat-x --discard-unlanded --delete-remote
```

## Common errors

- *target unrecorded* — the branch has no record here. Its record may be
  published but not yet fetched (`rwv fetch`); otherwise say how it is used with
  `rwv branch set-mode`. When it is a `--target` that has no record, record that
  branch first.
- *target conflict* — two writers recorded the branch differently. Both values
  are listed; `rwv branch set-mode` writes the one you choose.
- *target unreadable* — the entry does not read as a record; the refusal says why
  and which rwv release wrote it. `rwv branch set-mode` rewrites it.
- *target cycle* — the chain of targets returns to the branch. The chain is
  listed; pick a `--target` outside it.
- *name reserved* — the name is the one rwv keeps its branch records under, or is
  below it.
- *name exists* with `rwv branch create` — a repo of the workspace already has
  the branch. Open it with `rwv switch <W>`, or use another name.
- *push-branch diverged* with `rwv branch create` — the branch it would start
  at has diverged from its upstream; `--at <T>` starts from this clone's.
- *target holds unlanded work* with `set-mode` — the branch holds commits of the
  feature it lands into that the feature has not landed. Land the branch into
  the feature first, `rwv land` in its workspace, then retire it with `rwv land
  --retire`; or let the feature land them, after which the change runs. Where
  the branch is checked out nowhere, `rwv workweave create --branch <W>` opens
  it.
- *target no target* — the branch is declared, so its record names no branch it
  landed on. Name one with `--target <T>`.
- *protected declared* — a member branch the rename would move is declared by the
  listed weave branches, and is never renamed. Rename the feature to a name no
  weave branch declares for the member's branch: the refusal names the branches
  declaring it.
- *name exists* — `<new>` is a local branch, or a remote has it as last fetched.
  Choose another name, or with `--adopt` take up the remote's.
- *name declared*, *name feature* — a feature cannot take a name that a member's
  declared branch has, nor one another project's feature uses for a member both
  list.
- *checkout* — the branch is checked out in another workspace (named). Switch
  that workspace off it, or delete its workweave. A raw linked checkout that no
  workweave records is removed, and the primary's checkout detached, by the
  choice the refusal prints.
- *name no-such-branch* — `<W>` is a branch nowhere in the project repo, local or
  remote as last fetched. `rwv fetch` brings in what a remote has published.
