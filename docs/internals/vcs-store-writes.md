# Store writes, kept state, capabilities and advice

> **Implementation, not interface.** Nothing in this document is a stable
> surface: the structures described here may change without notice, and
> operating on them directly — with shell tools, file edits, or git commands
> against rwv-managed state — is not supported. Operations on or between
> workweaves go through rwv verbs. If you need an operation no verb provides,
> that is a UX gap: file it rather than working around it at the file level.

What a store write may do, what rwv keeps in a store and under which key, the
capabilities a backend may lack, and how an operator is told what to do by hand.
The reads these act on are in [`vcs-views.md`](./vcs-views.md); the writes to a
checkout are in [`vcs-checkout-operations.md`](./vcs-checkout-operations.md) and
[`vcs-checkout-writes.md`](./vcs-checkout-writes.md). The method inventory is the
table in `tests/source/seam_surface_test.rs`.

## Ref writes

`StoreOps` (`src/vcs/handle.rs`) writes branches and remotes only against what
the caller read, and says what happened.

- **Compare-and-swap.** `move_branch` moves or deletes a branch only from where
  its `BranchMove` says it is, and `set_takes_in_from` and `rename_branch` carry
  the value they expect. A fast-forward is checked by the backend with an ancestry
  read before the move, never by reading the VCS's error text. A move off a tip
  carries a warrant (`MoveWarrant`, `src/vcs/store_view.rs`): a fast-forward, a
  backup kept first, or a birth; a deletion carries a `DestroyProof`
  (`src/vcs.rs`).
- **Holding.** A store write that would move, rename or delete a branch some
  checkout holds (`Registered.holds`, which includes the branch an interrupted
  marker names) refuses `Why::HeldBy`: the branch moves through the checkout
  holding it. The backend reads the holdings inside the call and then moves by
  compare-and-swap; the two are not one atomic step, and a checkout attaching the
  branch in that window is parity with a ref written by hand.
- **Effects say what happened.** A store write's `Effect` is what its
  compare-and-swap made true, and core applies it to its `StoreView`. A checkout
  write's effect is derived from the view read after it, not from the plan. A hook
  that moves other refs during a write is not in the effect; the next write
  depending on those refs refuses by its comparison.
- **`push`** (`Publish::Tip` with a `Replace` of fast-forward-only or leased, or
  `Publish::Gone` with a `DestroyProof`) writes a remote's branch only from where
  the call says it is, and its effect is what the store's copy of the remote's
  branch became. A leased replacement or a deletion is compared at the lease's or
  the proof's tip. It gives back the tags the store's settings sent along, and
  `tags_with` says beforehand which those would be.
- **`fetch`** takes a `FetchClaim`, the proof that no other rwv fetches into the
  store meanwhile. It updates remote-tracking branches and prunes those a remote
  no longer has; no local branch and no checkout moves, but by a fetch line that
  writes local branches, and each that then lost its commits is returned with the
  commit it was at. rwv's own refs are kept out of every fetch line. Tags are
  the caller's to ask for: with `Tags::Taken` it brings the remote's and, where the
  store's own settings say to (git: `fetch.pruneTags`), deletes those the remote
  lacks, one that alone holds a commit kept as a backup first; with `Tags::Left` it
  brings, moves and deletes none. In a submodule it brings new tags with either and
  moves and deletes none. Its
  effect names each remote copy and each tag it wrote or pruned. A copy whose new
  tip does not descend from its old one keeps the old tip as a backup marked
  `Superseded`. A tag a remote moved to another commit is left where it is and
  returned with both commits, not counted a failure of the remote; **`take_tags`**,
  under the same claim, moves the ones core judged no live lock pins, and its
  effect names each tag it wrote. The commit a tag leaves is kept as a backup first
  where nothing else holds it.
- **`write_commit`** writes one commit and moves no ref. A branch takes it by
  `move_branch` or by a bring. `compose_rewrites` folds core's own rewrite of an
  integration's result into that integration's record, refusing a commit the
  record does not name.
- **`add_remote`, `repoint_remote`** write a remote; `drop_unclaimed` drops a ref in
  rwv's namespace that no key or backup names, keeping its tip first as a backup
  where nothing else reaches it.

## What rwv keeps in a store

`StoreView.kept` lists four things, each under a name the backend spells and the
backup mark persists in (`src/vcs.rs`, `RestorePointMark`): savepoints, backups, records
and unclaimed refs. The refs and files themselves are listed in
[`state.md`](./state.md).

### Savepoints

A savepoint is the state of a checkout or a branch at the start of an operation,
filed under a `SavepointKey` (`src/op_state.rs`) so that abort can put it back.

- `file_savepoints` is all or nothing for one key in one store. It compares each
  checkout entry's branch, tip and standing and each branch entry's tip. A branch's
  first filing under a key stands, so a branch an operation moves twice keeps the
  tip it held before the operation. A key journaled with entries in some stores
  and not others is partly filed: abort restores where filed and reports where
  not.
- **Keys and liveness.** A `SavepointKey` and a `RecordKey::Op` carry the id of the
  rwv operation that made them, and are live while that operation's record exists.
  Core finds the records of every workspace of the project through the workweave
  index before it drops anything, and `rwv doctor --fix` drops nothing while it
  cannot see every record: a record unreadable (another release's, torn), the
  workweave index unreadable, or a workweave the index names whose directory is
  absent. It lists the kept keys first and reads the records after, so a key it
  listed was filed after its record was written. It drops only keys no record names,
  calling `drop_savepoints` after keeping every tip the key's entries hold that no
  branch reaches. An operation's own cleanup drops its keys whole. A
  `RecordKey::Checkout` is never judged by a core record: its liveness is its
  checkout's.
- A savepoint that outlives its record is reported as `orphaned-starting-state`.

### Journal intent and key, never results

From the moment an operation journals its key, core journals each step's intent,
with the key and the target, before the seam call that performs it. Core does not
journal a step's result: a checkout write's result is in the operation's record
under its key, written by the backend inside the write's bracket, and a store
write's result is its compare-and-swap, which either made the journaled intent true
or refused. One fact has one record. The fields are in
[`op-state.md`](./op-state.md).

- **Where each write gets its key.** Every checkout write an operation makes takes
  the operation's record key: `bring` and `commit` as an argument, `integrate` in
  its `Integration`, `resume` and `recover` from the stopped operation's
  `Stopped.record` or the marker, `restore` from its plan's key. The backend writes
  the result into that record as the last step inside its bracket, before it
  removes the marker, so a kill before that step leaves the marker and `recover`
  finishes, writing the result.
- **How `recover` tells its own result.** Without guessing: a commit rwv authors
  inside a keyed operation carries the record key as an annotation; a replay's
  commits are read from the replay's own pick-by-pick record (see
  [`vcs-checkout-operations.md`](./vcs-checkout-operations.md)); a keyless commit is
  recognized by the parent, tree and message its marker records. A tip that is
  neither the marker's start, its intended end, nor so identified is someone else's,
  and `recover` refuses `Moved`.
- **Housekeeping.** Writes a verb makes before its operation exists (the guard's
  `recover`, bringing up a `Behind` checkout, recording an unrecorded one) are each
  bracketed and reported on their own; abort does not undo them.

### Records

`record(key)` reads what one of rwv's writes left under a key (its outcome once
done, its stop and hold, the commits it rewrote); `release(key)` removes it. A
record that should exist and does not reads `None`, and core treats that as
unknown, never as "nothing was rewritten": a record's rewrites are `complete:
false` whenever the backend cannot account for every commit the operation planned,
and an incomplete or missing one refuses the relock. Where the records live, by
key, is in [`vcs-checkout-writes.md`](./vcs-checkout-writes.md).

### Backups

- **Backups and set-aside edits are one kind of thing.** `keep` and `keep_edits`
  write a backup, and a set-aside of edits is a whole-state backup marked
  `RestorePointMark::SetAside`, under the same naming, never the VCS's own stash. Taking
  set-aside edits back is `rwv restore-point restore <repo> <name> --merge`. A restore of
  every path of one version that leaves none and leaves nothing of the other
  version still to take back renames the restore point's mark to
  `RestorePointMark::SetAsideTakenBack`, in one ref transaction inside the restore's
  bracket after its writes, so a rerun after a kill finishes the rename; no other
  checkout's marker or record may name it.
- **`guard_backups`** says, for the named backups, which a checkout's marker or
  record names (`held`) and which is the only home of a typed version (`sole_home`:
  a set-aside, or a carry's backup holding a version its plan names or a standing
  stopped-carry conflict points at). A set-aside stays the only home until every
  edit it holds is taken back. It reads every checkout's marker and record,
  so only `rwv restore-point drop` and `prune` call it. A `sole_home` backup is never
  dropped by `prune`, and `drop` takes it only under `--dropping-kept-versions`.
  `drop_backup` re-checks `held` inside the call and refuses, whatever the flags.
- A slot is a backup with a fixed name, one per branch or checkout, overwritten by
  the next keep into it; what it held before stays readable in the VCS's own
  history of that name until the VCS expires it.

## Capabilities a backend may lack

Each is reached through an `Option` (`src/vcs/capability.rs`); a missing one
refuses `Why::Unsupported`.

- **`Vcs::project_store`** (`ProjectStore`) is what only the project repo's store
  needs: the records branch and the lock's merge driver. The project repo's backend
  must answer `Some`; a member's need not. Its methods are separate calls because
  the fold writes up to two commits (a merge of the heads, then the change) and may
  only fast-forward the local branch to a remote's tip with no new commit, and
  publishing builds its commit on the remote's tip: so writing a commit with no ref
  (`write_records`) and the compare-and-swap (`advance_records`) are two calls, and
  publishing takes the commit it pushes. `records_branch` is read before any store
  is open, to reserve the name. The url remote is recorded for a remote `url_remote`
  may have found already present, so it is not `add_remote`'s write.
- **Records branch gone.** `records_tip` answers `None` both for never made and
  deleted. Core needs no choice from the operator for either: the reader folds the
  records of every records remote into the local entry by entry, merging heads with
  no common base from an empty base, and a writer commits that fold first. A
  records branch absent here and present on a remote is re-created by the next
  write ("records branch restored from <remote>"), and one absent everywhere starts
  a new history that any later-found copy folds with ("records branch started").
  Details are in [`records-branch.md`](./records-branch.md).
- **`MergeDriver`** is separate because a VCS may hold records without running
  merge drivers; without one, `rwv.lock` merges as text and a conflict stops for
  the operator. `install` writes the driver's configuration only, each write
  idempotent. `declare` is one call for both declarations core writes: the working
  copy's in place, and a commit's returned as text for core to commit, since the
  commit is core's. `merging_commits` is what the driver reads while the VCS runs
  it.
- **`StoreOps::linked`** (`LinkedCheckouts`) makes checkouts linked to one store. A
  backend with none answers `None`; a workweave's member is then a clone made by
  `clone_from`, and core moves commits between it and the primary's clone with
  `take_from`. Each clone is its own store, with its own savepoint key. Creating
  and removing a linked checkout are bracketed in the store's shared state; see
  [`vcs-checkout-operations.md`](./vcs-checkout-operations.md).
- **`StoreOps::nested`** (`NestedCheckouts`) makes the checkouts of other
  repositories nested in a store's checkouts: create, follow, discard, fetch and the
  holds of a nested module's data, and lists the nested stores a removal takes
  (`removed_with`). A backend with none answers `None`, and a removal
  then takes no nested store.

## Advice and vocabulary

An operator is told what to do by hand through a table, not through text a
backend composes (`src/vcs/advice.rs`).

- An `Action` is something an operator runs by hand in one checkout, in
  VCS-general words, with `<placeholder>` arguments core fills from what it judged.
  No action drops a commit or an edit, or names a force, a reset or the checkout's
  record of its moves. Anything that reads or restores rwv's own records (backups,
  set-aside edits, operation records) is an rwv verb, never a VCS command.
- `Vcs::advice` returns the VCS's spelling of an action, or `None`. `Action::said`
  is the action in VCS-general words, printed where there is no spelling. Every
  choice core offers is a sentence in VCS-general words an operator can follow; a
  spelling follows as "VCS action (git: ...)". Nothing is withheld for lack of a
  spelling: the sentence stands alone. The advice test is whether the line would read
  the same for another VCS.
- **One vocabulary** in every core text, flag and type name:

  | Thing | Core's word | Never in core text |
  |---|---|---|
  | the version of a path recorded for the next commit | "the next-commit version"; flag `--next-commit` | staged, index, cached |
  | the file in the checkout | "the file", "the working version" | worktree |
  | the carry's planned result for a path | "the carried version"; flag `--carried` | |
  | the side the checkout stands on, and the side taken in | "yours", "incoming" | ours, theirs, HEAD, local, remote |
  | an operation stopped for the operator | "stopped" | rebase, cherry-pick, merge in progress |
  | the VCS's in-use mark | "the VCS's in-use mark" | index.lock |
  | the record of where a checkout stands | "the checkout's record of its moves" | reflog, HEAD log |
  | backups and set-aside edits | "backup <name>", "set aside as backup <name>" | stash |

  No git word appears in core's text or in a type name visible to core. Where a git
  user would look for git's word, the advice line after the sentence gives git's
  spelling. `check_vocabulary_and_spelling` and the published-text checks in
  `src/bin/generate-explain.rs`, and the seam closure test
  (`tests/source/git_seam_closure_test.rs`), hold the rule.

## What core does not know

Git's index, staged versus unstaged and conflict stage order; the reflog as such
(core sees `Standing`); the stash; a symbolic HEAD (a checkout is on a branch or
detached); remote names, refspecs, `refs/rwv/*`, trailers, `.gitattributes` and the
merge driver's configuration; tag decoration on ids except where display code asks;
the layout of the git directory, the common directory and worktree registration
files; and how a backend records its progress, stops and recoveries, and where its
markers, records and holds live.

## One form per record

Every operation and recovery rule reads each record in one form:

- the operation record in this release's schema, else `unreadable-op-record`;
- liveness from the checkout's hold only (`src/liveness.rs`), never a pid, start time
  or clock of rwv's own;
- a stop from the backend's records (op-keyed, or the checkout record), an
  interruption from its marker with no live holder; neither from the VCS's message
  text;
- a carry's phase from its marker only;
- the branch a set-back left from its checkout record, never a log message;
- set-aside edits from backups of the set-aside mark only, never the VCS's stash;
- standing from the `HEAD` log's commits, and whether an entry has a message,
  only.

A ref in rwv's namespace that no key, backup or record names (a key-only savepoint
name an earlier release wrote, a namespace a later release added) is read as
unclaimed and reported as `unrecognized-starting-state-ref`; plain `rwv doctor --fix`
leaves it, and `--fix --drop-unrecognized-refs` drops it after keeping its tip. What a release of rwv handed to a VCS structure the operator
also uses is the operator's afterward; rwv does not read it.
