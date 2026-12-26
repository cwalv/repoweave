# VCS errors

When a VCS call underneath `rwv` fails, rwv does not decline — it was stopped.
The failure still carries a stable kebab-case name for the *condition*, and
that name is what a machine consumer is meant to branch on rather than parsing
the message text. This page has one entry per name, so a kind read off a
machine surface can be looked up without translation.

Sync's own per-repo failure kinds are here too. They say why a repo did not
reach the target, and they are on this page because they are in the same JSON
object as the names above: sync's kind is the outer one and the VCS kind, when
there is one, is the `cause.kind` beneath it. A reader holding a failed repo
outcome needs both, and splitting them across two pages would publish how rwv
is built rather than anything about the failure.

## How this page differs from Refusals

[Refusals](./refusals.md) names conditions rwv *could have acted on and
declined*. The names here are the other half: a git call rwv was in the middle
of came back with a failure it could recognize. rwv did not decline — it was
stopped. VCS and filesystem passthroughs are outside the refusal class on
purpose: the absence of a refusal token is meant to be informative, so a
passthrough must not borrow one.

The practical consequence is that **the exit is usually git-side**. A refusal's
exit is something to do to rwv; most exits below are something to do to the
repository, after which the rwv command re-runs unchanged.

A condition that two registers name keeps its single entry wherever that entry
already lives — `untracked-collision` is shared with the refusal register and
is documented on [Refusals](./refusals.md);
`head-unreadable` is shared with `rwv doctor` and is documented on [Doctor
findings](./doctor-findings.md). `rwv explain` serves an entry without regard
to which page holds it, so the split costs a reader nothing.

## Where these names appear

- `rwv sync --json` / `rwv land --json`, under a failed repo outcome, as
  `failure.kind` — always present — and as `failure.cause.kind`. An
  `merge-failed` or `rebase-failed` failure always carries `cause`. A
  `head-unreadable` failure may not; its `cause` is then omitted rather than
  null.
- The published schemas under `docs/reference/schemas/`, where the same set
  appears as an `"enum"`.

`rwv explain <kind>` serves the entry below verbatim.

---

### `branch-rewritten`

**Condition.** A checkout on a branch differs from its HEAD, and the record of
where the checkout last stood names a commit its branch no longer contains: the
branch was moved backward or sideways by a move made outside the checkout, or
by a ref update run in it with no message. For git, the checkout's newest HEAD
reflog entry, past any such ref update, is a commit HEAD does not contain.
Carries that commit as `stood_at` and HEAD as `head`.

**What it means.** The checkout's files may hold the old commit's content,
which would read as edits returning the branch to it; rwv cannot tell them from
edits made in the checkout. It judges neither, and offers no commit.

**Exits.** Set every difference aside without recording any of it: that leaves
the checkout at `head`, which ends this. Take back only your own files from
what was set aside afterwards. (For git, `git stash push`.)

### `checkout-unreadable`

**Condition.** A directory is meant to be a checkout, and its records do not
read.

**What it means.** The directory has a VCS entry (for git, `.git`), but the VCS
either cannot read it or answers for an enclosing checkout instead: an empty or
damaged `.git` directory, or a `.git` file naming a directory that is gone.
A clone whose repository is recorded as having no working copy while it holds
one is read the same way, and its message says so: `rwv doctor --fix` repairs
it, as the [`marked-bare`](./doctor-findings.md#marked-bare) finding says.

**Exits.** Repair the entry, or remove the member's whole directory (after
saving anything in it you want) and let `rwv update` clone the member again;
removing only the entry leaves files with no records, which `rwv update` does
not clone over. Then run the rwv command again.

### `checkout-unrecorded`

**Condition.** A checkout on a branch differs from its HEAD and the VCS holds no
record of where the checkout last stood. (For git, the checkout's HEAD reflog has
no entry: git expired it from an idle checkout, it was expired by hand, or
`core.logAllRefUpdates` is `false`.)

**What it means.** Without that record rwv cannot tell the branch having moved
under the checkout from edits made in it, since both leave files that differ from
HEAD. It judges neither. `recording_off` is `true` when the VCS is set never to
record it, which is why it holds none. (For git, `core.logAllRefUpdates` is
`false`.)

**Exits.** Where none of the differences is the branch's move reversed,
`rwv doctor --fix --take-files-as-edits <checkout>` records that the files stand on the
branch's tip and writes nothing to them, so the next verb judges every
difference as an edit. Otherwise set every difference aside without recording
any of it; setting them aside makes the VCS record the checkout at the current
tip, which ends this. Where the differences are all yours, taking them back
afterwards brings them back and the next verb judges them as edits. With `recording_off`, turn
recording on first; the message prints the VCS action that does. (For git,
`git stash push` sets the differences aside, `git stash pop` takes them back,
and `git config core.logAllRefUpdates true` turns recording on.) Differences
that are only the branch's move are taken back with the recipe on
[Shared-refs drift](../explanation/joints/shared-refs-drift.md).

### `vcs-failed`

**Condition.** A VCS call failed for a reason rwv has no more specific name
for: the VCS ran and reported a failure, or rwv could not run it, could not
read what it wrote, or could not read or write a file the operation needed.
Carries `what` failed and the `detail`.

**What it means.** This is a wide fallback: a backend maps to the most specific
kind it can detect and lands here for everything else. Its presence is not
itself a diagnosis — the detail it carries is. Where the VCS ran, `what` names
the command as an operator could type it and `detail` is the VCS's own account,
unedited. Where it could not run, `what` names what was attempted and on what
path, and `detail` is the operating system's account: `what` naming the VCS
command with a not-found `detail` means the VCS is not on `PATH`; with a
permission `detail`, it is, and is not executable by you.

**Exits.** Read `what` and `detail` together. Run the same command by hand to
see it in context, or fix what the operating system reported (a missing VCS,
a permission denied on the repo or its parent, a full or read-only filesystem,
a path another process removed) and re-run.

**Note for consumers.** Do not branch on this kind expecting a stable
condition. A failure that gains a specific kind in a later release stops
arriving as `vcs-failed`, and that is the intended direction of change.

### `hook-rejected`

**Condition.** Adding a worktree registered its destination and then failed,
which is the shape a hook rejection takes. (For git, `git worktree add` fails
after registering, the shape a `post-checkout` hook rejection takes.)

**What it means.** The registration is written before the hook runs, so the
destination is a registered worktree even though the command failed. Because
rwv detects this state by observing that the VCS wrote the worktree's record
before failing, check `stderr` (which holds the hook's or the VCS's own
output) to confirm the cause.

**Exits.** Read `stderr` for the hook's own reason and satisfy it. The
destination is registered, so remove the worktree with the VCS before re-running. (For
git, `git -C <repo> worktree remove <path>`, which drops the record too where the
directory is already gone. Where a link stands at `<path>`, take the link away
first: `worktree remove` follows it and empties what it leads to. Do not run `git
worktree prune` for it: that drops the record of every checkout whose directory is
gone, with what was staged there.)

### `merge-failed`

**Condition.** A sync failure kind. A merge commit the target's `history`
setting asked for could not be composed in a repo. Says that the merge did not
finish, not why.

**What it means.** The why is in `cause`. A conflict arrives as
`rebase-conflict` (its `op` says a merge stopped) and leaves the repo with the
merge in progress for the operator to resolve and mark resolved; anything else is a
VCS failure that changed nothing.

**Exits.** Branch on `cause.kind` and follow that entry. After a conflict,
resolve it and mark it resolved, then `rwv land --continue`, which commits the merge with
the receiving tip as its first parent, or `rwv abort`.

### `mid-operation`

**Condition.** rwv was about to reposition a detached HEAD and found the
repository stopped in the middle of a VCS operation: a rebase, merge,
cherry-pick or revert waiting on its conflict or its commit, or a bisect. `operation` names which, as
`mid-rebase`, `mid-merge`, `mid-cherry-pick`, `mid-revert` or `mid-bisect`.

**What it means.** The repository holds operator state — a partly applied
result, or a bisect's marks — that moving HEAD would lose. rwv stopped before
moving anything.

**Exits.** Finish or abandon that operation with the VCS (for git, `git -C <repo>
status` names its own continue and abort), then re-run. A verb that judges a
repo before acting refuses this state up front, as the `edits` kind's
`mid-operation`; this kind is the same state met by a VCS call partway through.

### `move-taken-in-part`

**Condition.** A checkout's branch moved under it, and the checkout already
holds the moved tip's entry for some path the move changed, taken in a way its
history does not record (a hand refresh, a hand `git add` after a refresh that
wrote some files and not others), while other paths the move changed, listed as
`paths`, still hold the commit it moved from in both index and file.

**What it means.** Each listed path may be drift a refresh never wrote or a
return to the old commit staged by hand; nothing tells them apart. rwv judges
neither, refreshes nothing, and offers no commit.

**Exits.** Set every difference aside: that leaves the checkout at HEAD and
ends this. Take back only your own files from what was set aside afterwards.
(For git, `git stash push`.)

### `not-a-checkout`

**Condition.** A path rwv needed to be a checkout is not one, or is not there.

**What it means.** rwv reached a path the manifest or lock names and found
nothing it can operate on. The common causes are a clone that never completed,
a directory removed by hand, and a manifest entry whose path no longer matches
the tree.

**Exits.** `rwv doctor` reports the structural version of this across the whole
workspace and names the repair. For a single missing checkout, `rwv update`
re-clones it from the manifest. If the path is wrong rather than the tree, fix
the manifest entry and re-lock.

**Where this sits.** [Doctor findings](./doctor-findings.md) covers the
workspace-scale form.

### `not-in-store`

**Condition.** A question about a commit named a commit, or a file of one,
that the repository's store does not hold. Carries the object's id as `id`.

**What it means.** The commit was never fetched into this clone, was dropped
from a shallow clone's depth, or was rewritten and garbage-collected upstream.
For a file, the tree names it and the store has lost or never fetched its
content (a partial clone).

**Exits.** Fetch into the clone, with `rwv fetch --repo <repo>`, and run the
command again. If the commit still is not there it is gone rather than
absent, and whatever names it — usually the lock — has to move: `rwv member
pin <repo> <rev>` pins a reachable revision.

### `rebase-conflict`

**Condition.** An in-flight replay stopped on a conflict that needs a person.
The `op` field names which replay it was. The schema admits `rebase`, `merge`
and `cherry-pick`; rwv raises this kind only during a rebase, so `rebase` is
the value a consumer receives.

**What it means.** The repository is left in the VCS-native in-flight state, on
purpose: conflict markers in the working tree and the replay's own state
directory. Nothing was rolled back, because rolling back would discard the part
of the replay that already applied.

**Exits.** Resolve the conflicted files and mark them resolved, then resume with the rwv
verb that started the replay — `rwv sync --continue` or `rwv land
--continue`. Resume through rwv rather than through git directly: rwv has
remaining phases after the replay, and a replay finished behind its back leaves
them undone. To abandon instead, `rwv abort` rolls the op back to the state it
started from.

### `rebase-failed`

**Condition.** A sync failure kind. A rebase the target's `history` setting
asked for did not land a repo on the target. Says that the replay did not finish, not why.

**What it means.** The why is in `cause`, and reading it is the whole point of
the split: a conflict needing a person and a repo git could not read are the
same kind here and different `cause.kind`s underneath. A conflict arrives as
`rebase-conflict` and leaves the repo mid-replay; anything else is a git
failure that changed nothing.

**Exits.** Branch on `cause.kind` and follow that entry — `rwv explain` serves
it the same way it served this one. With no `cause`, the `message` field is all
there is; that combination means the replay failed through a path that had no
typed error to carry, and the message is the VCS's own account.

### `refused`

**Condition.** The VCS declined something rwv asked of one checkout, and wrote
nothing (or only what the refusal's account names): a write (moving it,
committing in it, or recovering an interrupted write there), or a reading of a
spelling that would have to pick one meaning. `why` says what it found: the
checkout or its branch moved since it was read, another rwv call is writing
it, the VCS marks it in use, an operation is stopped or interrupted there,
edits stand on paths the write would change, the move is not a fast-forward, a
hook refused it, the checkout was replaced while rwv held it, or a spelling
names more than one commit.

**What it means.** rwv compares what it read with what stands at the moment
it writes, under the checkout's own hold, and writes nothing over a state
that changed. An edit is never overwritten. A spelling two refs answer to with
different commits — a tag and a branch of the same name, for instance, typed
on the command line or written in a manifest or a lock — is refused rather
than read by the VCS's own precedence: `why` names each meaning in its full
spelling, with the commit it names, so the commit acted on is never one the
writer did not mean.

**Exits.** Run the verb again, which reads the checkout afresh. Where another
rwv call is writing it, wait for that call. Where edits stand on paths the
write would change, commit them or set them aside first. Where an rwv write
was interrupted there, run the verb the refusal names, which finishes it. For
an ambiguous spelling, spell the one you mean in full — one of the spellings
`why` names, or the full commit id; where the lock or manifest holds it, pin
it again with `rwv member pin <repo> <rev>` using the full spelling, or rename
the ref that was not meant.

