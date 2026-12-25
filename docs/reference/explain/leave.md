# rwv leave

## Purpose

Stop using rwv, and jj, on repositories. What is left is git's own repository with
its worktrees, usable with git alone: every branch, commit, file, edit (those set
aside too) and setting of yours that stands is kept as it was.

Three things go for good:

- **jj's log of operations.** `jj undo` and `jj op restore` cannot go back to
  anything before.
- **Edits you threw away**, which jj still had. Until now `jj op restore` could
  bring them back. With them go commits that only a `.jj` you deleted earlier had
  listed.
- **The `.jj` itself**, also where you used jj in the repository before rwv. `jj git
  init --colocate`, run there, starts a new one, with a log that begins then.

`leave` takes a repository with every checkout of it, in the primary and in each
workweave, so it runs in the primary. Everything is judged first, in every
repository named, and a refusal changes nothing in any of them. Then it waits for
an rwv that is writing to one of them, and keeps others from writing until it is
done. A write that was cut short there is finished or put back; one that can be
neither stops the run before anything is removed, and the message prints what to do.
After that each step is finished in all of them before the next begins:

1. **Edits are taken in.** Where a repository has jj's store beside it (`.jj`),
   each checkout that has a `.jj` is read once more, so that nothing you did since
   is missed.
2. **What only jj lists gets a branch.** jj lists commits that are on no branch;
   git would delete them in time. Each line of them gets one branch at its newest
   commit, `kept-<short id>`, with `-2` and so on after it where that name is
   taken. An empty commit with no description, which jj throws away itself, gets
   none.
3. **rwv's log of operations goes**: the refs under `refs/rwv/log/`. A commit that
   only one of them held is kept as a restore point. `rwv undo` refuses an entry
   that changed a repository rwv has left, also once rwv is used there again.
4. **jj's refs and store go**: `refs/jj/*`, the two settings that hide them
   (`refs/jj/keep` in `log.excludeDecoration` and `transfer.hideRefs`; other values
   of theirs stay), and then each checkout's `.jj`. Where jj's store does not open,
   or one was moved aside there, `refs/jj/keep/*` and those settings stay, since
   only those refs hold what that store listed.

What a write that was given up had set aside, below `rwv-store-given-up` in the
repository's git directory, may be the only copy of a file. It stays, and the
output names it.

Restore points stay, and so do `rwv.toml`, `rwv.lock`, the branch `rwv-records`
and the workweaves with their index. The next rwv verb that writes in one of the
repositories takes it up again.

A run that was cut short is finished by running the same line again. There is
nothing to continue or to abort.

## Invocation

```
rwv leave <repo>... [--json]
rwv leave --all [--json]
```

- `<repo>` — a member by its path below the weave root (`github/acme/lib`), or
  `projects/<name>` for a project repo.
- `--all` — every repository of the weave, those of all its projects. This also
  removes the rest of rwv's log, `.rwv/log`, and in each project repo the
  settings of the lock's merge driver (`merge.rwv-lock.*`) that hold the value rwv
  writes. git would otherwise call a driver that is no longer there. `rwv doctor
  --fix` sets them again.

## Output

Before anything is removed, for each repository: its checkouts; that jj's store
does not open, where it does not; each branch made, with the commits on it by id,
change id and description; what stays there and why; and each branch that is on a
commit jj holds in conflict. git shows directories named `.jjconflict-*`
there in place of the files, so the line gives the entry of the VCS's log of the
branch's moves where it was before (for git, its reflog). The VCS can put the
branch back on it (for git, `git branch -f <branch> <entry>`).

Then one line for each repository left, with each `.jj` that was removed and the
restore points that stay.

`rwv leave --json` prints one envelope once every repository is left: each of the
`repos` with its `checkouts`, the `branches` made and the commits each `holds`,
the branches `in_conflict` with where each was `before`, its `restore_points`, and
what else is `kept` and why, each `.jj` that was `removed`, and why jj's store was
`unread` where it does not open; and whether rwv's own log was removed
(`log_removed`).

Schema:

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.2/docs/reference/schemas/leave.json (`rwv explain leave --schema` prints it in full)

## Exit codes

- `0` — every repository was left.
- `3` — `--all` left every repository but those a link leads to in another
  workspace, each named with its link (`not_left` under `--json`).
- `1` — refused, and nothing was changed (see the tokens below); or a step failed,
  and the same line finishes the run.

## Examples

```
rwv leave github/acme/lib
rwv leave projects/tools github/acme/lib
rwv leave --all
```

## Common errors

- `repository-inside-jj` — a git repository is inside `.jj`, so it would go with
  it. The message prints the line that brings it out: `jj git colocation enable`,
  or a move where another repository stands at `.git`.
- `jj-workspace-outside-git` — a jj workspace that is no git worktree needs jj's
  store. Commit there what you want to keep, then `jj workspace forget <name>`.
- `op-in-progress`, `op-parked` — an operation holds the primary or a workweave
  with one of the checkouts; finish it or `rwv abort` it.
- `unfinished-verb`, `unreadable-log-entry` — rwv's log of operations shows a verb
  of the weave begun and not finished, or an entry that this rwv cannot read. The
  message prints what ends it.
- `shared-clone-referenced` — a link leads to the repository in another workspace.
  Nothing there is changed: run `rwv leave` in that workspace, or `rwv leave --all`
  here, which goes past it.
- `clone-topology` — the directory is a linked checkout of a repository outside
  this weave.
- `missing-canonical-clone` — no repository stands at a path named.
- `wrong-checkout-kind` — run in a workweave; the message prints the line for the
  primary.
