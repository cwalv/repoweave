# The deletion rule and removing stores

Removing a branch, a workweave or a member is the one place a multi-repo tool can lose
work that single-repo git would also lose, and the one place it can lose it across
repos at once. rwv holds a single bar there: **a verb never deletes what only the
deleted thing holds, unless the operator names that loss, and a named loss is kept as a
restore point where a restore point can exist.** This page states what each deleting verb removes,
what keeps a branch alive, and what removing a store asks first.

## What belongs to a branch

`rwv branch delete <W>`, `rwv workweave delete <name>` and `rwv land --retire` delete a
weave branch `W` and what belongs to it: the project branch `W`, which may exist only
on a remote as last fetched, and in each member `W`'s `rwv.toml` lists, the branch named
`W` that no live weave branch declares. A declared branch never belongs, so no cleanup
touches the branches a line's members sit on. A weave branch is **live** when its tip,
local or remote-tracking as of the last fetch, exists in any project of this machine's
workspaces.

## The deletion rule

A branch that belongs is deleted when all of these hold; otherwise it survives, with its
record, reported with its reason:

1. **It has landed.** Every commit on it is reached by the branch `W` lands into: the
   target of its record, or `--target <T>`. Members are judged first. This is ancestry,
   the same test a landing uses; nothing else proves it.
2. **It is not pinned.** No live lock outside `W`'s own pins a commit only this branch
   reaches.
3. **For the project branch,** it is not an open pull request's head (published, its push
   branch landed on neither the target nor the target's remote-tracking branch, and
   holding a change neither carries: a copy a replay or a squash left, which they carry
   as other commits, is no open head), and no member branch that belongs survives.
4. **`W` has no dependents:** no other branch's record lands into it.
5. **No other checkout is on it,** and none is stopped in something that goes back to it.

| Survivor reason | Meaning |
|---|---|
| `unlanded` | commits the target lacks; with the fact `patch-equivalent` where the target holds commits carrying the same changes |
| `pinned` | a live lock pins a commit only it reaches |
| `open-head` | its published copy is a pull request head holding a change the target carries nowhere |
| `members` | the project branch, while a member branch that belongs survives |
| `dependents` | another branch's record lands into it |
| `checked-out` | another checkout is on it, or goes back to it |
| `unread` | whether it has landed, or who pins it, could not be read |
| `unconfirmed` | its remote did not take the delete, or did not say whether it did |

A delete that leaves a survivor exits with status `3`; the survivors are listed, and
under `--json` named with their reasons. A branch whose work the target holds here is
deleted offline too; the rule asks a remote only where a branch has not landed as last
fetched or a push branch is to go, and only the remotes the branches have an upstream
or a push branch on. The record goes with its branch, unless a copy of the branch stays at
a remote or a workspace is aligned for it. A name that has nothing but a record is
deleted by dropping that. Records of other branches stay: `rwv doctor` lists those whose
branch exists nowhere (`stale-branch-record`), and `--fix` drops them.

## One step here, then the remotes

Everything that goes on this machine goes in one step: the branches of all repos, what
their configuration said of them, and the record. Where one of them cannot go, none has.
A commit made on one while the delete looks at it is judged with the rest.

A push branch goes after that, each only from the tip it was judged at, so what a
colleague pushes in between stays. The members' go first and the project's last, and it
stays while a member's does, since it says which members the branch has. A
remote that does not take the delete leaves the branch gone here and standing there: it is
listed as `unconfirmed` at that remote, the record stays, and the exit status is `3`. The line
printed ends it once the remote takes it. It judges anew what the remote has by then: a
commit that came since is a question of its own, which the first word does not answer.

## Named consents

Each flag lifts one clause and names what it gives up:

| Flag | Lifts | Keeps first |
|---|---|---|
| `--discard-unlanded` | clause 1, the landed condition | the tip of each branch it deletes, as a restore point; a detached HEAD's commits |
| `--discard-uncommitted` | the dirt refusal | each checkout's uncommitted edits as a commit on its HEAD, then the restore point |
| `--delete-remote` | nothing: it also deletes each push branch of what belongs that has landed on the target's remote-tracking branch | its tip, locally |
| `--delete-remote-unlanded <repo>` | the landed condition on that repo's push branch, an open pull request head included; needs `--discard-unlanded`; never the push branch of a declared-mode project branch (record it as a feature first) | its tip, as a restore point; deleted only from the tip it was judged at |
| `--discard-unpublished` | the stores' refusal below, over the edits in a nested repository too | nothing: it goes with the store, for good, and lists what went |

No flag lifts clause 2, 4 or 5. A pinned branch survives `--discard-unlanded`, and so does a
branch with dependents, since they would be left targeting nothing. Remote deletes never run unless named, and never on a declared branch.

A declared line that is being given up unlanded is first recorded as a feature
(`rwv branch set-mode <W> feature --target <T>`), which makes it an ordinary branch
the flags above apply to. The survivor a plain delete leaves (`open-head`) and the
`protected` `declared mode` refusal print both steps.

## Published copies the rule leaves

A push branch the flags do not reach stays on its remote, and every deleting verb,
`rwv land --retire` included, names it in a `published:` line with the lines that
delete it. Publishing and unpublishing are outward steps, so no verb deletes a published
copy unless named. Each copy is read against the branch `W` lands into, on that remote
as last fetched:

| Standing | Meaning | What deletes it |
|---|---|---|
| has landed | the branch it lands into reaches it | `rwv branch delete <W> --target <T> --delete-remote`, then `rwv push`, which publishes the dropped record |
| holds only changes `<T>` already carries | it has not landed, but `<T>` carries every change it holds as other commits, as a replay or a squash leaves it | `--discard-unlanded --delete-remote-unlanded <repo>`, which keeps it as a restore point first, then `rwv push` |
| holds commits `<T>` does not reach | it holds a change `<T>` does not carry; publishing `<T>` and fetching may show it landed since | the same, as giving it up |

Carrying every change is the fact `patch-equivalent` read the other way round: evidence
for the confirmation, never a proof that it landed. A member's copy carries every change
when `<T>` holds commits carrying the same changes, each or squashed. The project's copy
is read through what its `rwv.lock` pins, since a landing writes that file afresh: each
member pin the copy moved since it parted from `<T>` must be carried on `<T>`'s pin for
that member, and every other path the copy changed must hold the same content on `<T>`. A
path `<T>` has changed since reads as not carried.

## A workweave's removal

`rwv workweave delete` refuses, before changing anything, a checkout with uncommitted
changes, a detached HEAD holding commits no branch reaches, a checkout somebody locked, and
anything that does not read.
It also refuses when the workweave's marker, the project clone's index and its project
checkout's link to that clone disagree, restoring nothing and naming `rwv doctor --fix`.
Then the workweave and the branches the rule gives up, where its branch is a feature, go in
one step.
This covers every checkout under the workweave, one no manifest names included. What goes
and is kept nowhere, the ignored files in a checkout first, is counted and named.
A workweave whose recorded directory is gone is a full deletion as well: the
rule judges the branch its project checkout's registration has checked out (deleted, or
kept and listed), what only a registration holds is kept as a restore point and named, the
stores they keep are asked as below, and then the
registrations and the index entry go. A verb addressed at such a workweave with `-w`
refuses (`stale-registry-entry`); `rwv workweave delete <name>` is the way out. `rwv land --retire` asks the same: an edit in a member, a commit on no branch, a lock and
a missing folder refuse before the landing, and over anything else the landing is done and the
workweave is left, with the `rwv workweave delete` line that goes on, and status `3`.

## Removing a store

A member's checkout is a worktree of a store, and so is each submodule inside a
checkout. Removing the checkout in the primary weave destroys the store, since the clone
is the repo's only copy. In a workweave, the worktree goes and the shared store stays,
but a submodule store a workweave's checkout keeps goes with it, and so does a repository
somebody cloned or made inside the checkout. In both cases nothing
else holds what the store holds that no remote has. Removing one member asks for more, and
is said at the end.

So before a workweave goes, rwv asks **every store that goes with it** what it holds that no remote-tracking branch of a remote the
store has reaches: a branch, a tag, a restore point, an operation's starting state, edits the VCS set
aside, a checked-out commit on no branch. What one of the remotes names itself, by a tag
no branch reaches or a branch of its own, is no store's alone. It asks the remotes first,
so the answer is what they hold now; a nested repository's own refs stay as they are while
it is asked. The exception is a store that holds only what it
fetched: no ref but branches and remote-tracking branches, each reached by its
remote-tracking branches as last fetched, and a record of where its checkout stood that
names only clones, checkouts and resets to fetched commits. A submodule or clone nothing was
committed, set aside or tagged in is judged without reaching its remote, so deleting or
retiring a workweave over an untouched one works with the network down. The
exception does not hold for a remote that is a directory of this machine: it is always looked at,
and one that is gone, or goes in the same removal, counts as no remote. A repository
committed as a gitlink that `.gitmodules` does not describe is a store like any other, and
so is each repository in the checkout's files, bare or not, whether or not the checkout
ignores the directory it is in.

What such a repository has not committed counts too: an edit or an untracked file in one
refuses as its commits do, one the VCS was told not to look at included. Files that repository itself ignores do not count. A linked
worktree of a repository outside the checkout is asked for its edits, and for the commits
its detached HEAD stands on that no ref reaches, since every other commit stays where that
repository is. One rwv cannot read refuses, and in a workweave no flag lets it go. An operation stopped in
one refuses whatever the flags, until its own continue or abort ends it.

The removal refuses before it changes anything in two cases:

- **`dropped-repo-has-unique-commits`**: the store holds work no remote has. Files
  kept beside the commits, such as Git LFS's in `.git/lfs`, are not looked at. The refusal
  names each item, and gives each nested repository a line: its path, what only it holds,
  the first few files by name. Publish or merge the work, take back set-aside edits, or drop a restore point you do not want with
  `rwv restore-point drop`.
- **`remotes-unconfirmed`**: a remote did not answer, or not in time, so the comparison
  cannot be made. It says nothing about whether work would be lost.
  Run the removal again when it answers.

`--discard-unpublished` lets the removal go on with the work no remote holds, judged
against the remotes as last fetched, and lists what went. In a nested repository it lets
the edits go too, for good: the one flag of the removal verbs that does. What appears in
such a repository after it was judged refuses, since nobody consented to it. No restore point is kept for it,
because the restore point would be inside the store being removed. A removal that touches no
store asks no remote at all.

No sync, landing or pull removes a clone in the primary: one whose member the new
entries drop stays, and the output names what keeps it and the removal that takes
it, `rwv member remove <repo> --delete`.

`rwv member remove <repo> --delete`, and a sync, landing or pull that drops a member of
a workweave, ask nothing and refuse over none of this. The member goes off the list, and
its checkout goes only where [nothing holds it](../../reference/cli.md#what-holds-a-checkout).
Else it stays, the output names what holds it, and the exit status is `3`. A sync or pull
that adds a member makes its checkout only after the operation ends.

## Related

- [Destructive operations](../destructive-operations.md): the policy of named consents and kept restore points.
- [Workweave lifecycle](./workweave-lifecycle.md): where deletion sits in a workweave's life.
- [Landing](./landing.md): `--retire` and the target the rule compares against.
- [`rwv branch delete`](../../reference/cli.md#rwv-branch-delete-w---target-t---discard-unlanded---delete-remote---delete-remote-unlanded-repo---json---project-name) and [`rwv restore-point`](../../reference/cli.md#rwv-restore-point).
