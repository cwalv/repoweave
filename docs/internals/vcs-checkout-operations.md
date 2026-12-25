# Checkout operations: bring, commit, integrate, backups and linked checkouts

> **Implementation, not interface.** Nothing in this document is a stable
> surface: the structures described here may change without notice, and
> operating on them directly — with shell tools, file edits, or git commands
> against rwv-managed state — is not supported. Operations on or between
> workweaves go through rwv verbs. If you need an operation no verb provides,
> that is a UX gap: file it rather than working around it at the file level.

The operations that write a checkout (`CheckoutOps` and `LinkedCheckouts`,
`src/vcs/handle.rs`, `src/vcs/capability.rs`), and the rules each keeps. Every one
takes the checkout's view it was planned against, compares it inside the call,
runs under the bracket and hold of
[`vcs-checkout-writes.md`](./vcs-checkout-writes.md), and returns the view and
effect read after it, as [`vcs-views.md`](./vcs-views.md) says. A carry, the
operation that moves edits onto a branch's new tip, is in
[`vcs-carry.md`](./vcs-carry.md). The method inventory is the table in
`tests/source/seam_surface_test.rs`.

## `bring`: put a checkout on a commit or a branch

One operation for every move of a checkout (`BringTo`, `src/vcs/bring.rs`):

| `BringTo` | Moves |
|---|---|
| `BranchTip { edits }` | A `Behind` checkout, a set-back one, or under `SetAside` an `Unknown` one, onto its branch's tip |
| `Advance { to, warrant }` | The branch the checkout is on, and its files, forward to `to`, as the warrant allows: a fast-forward, or a move off a tip a backup in the store holds |
| `Switch { branch, departure }` | The checkout onto another branch, created at its start where absent |
| `Detach { at, departure }` | The checkout onto a commit, off any branch |
| `TakeFilesAsEdits` | Nothing moves: the files are recorded as standing on the tip, so every difference reads as an edit |
| `Rewritten { to, key }` | The branch to a rewrite of its tip that the record under `key` names, with the files brought along in the same step |

- **Plan, then act.** `plan_bring` writes nothing. Plans report, writes refuse: a
  plan whose `held` is non-empty under `EditsPolicy::Refuse` is the report that
  `bring` would refuse with `Why::EditsHeld`. `plan_bring` itself refuses only a
  state no bring could start from (`Moved`, `Stopped`, `Interrupted`, `Busy`,
  `Rewritten`, `StandingUnknown`, `Unsupported`). It classifies each path the bring
  would write; for a `Behind` checkout it compares the files with `files_at` to tell
  the operator's edits from the move's residue. `bring` re-reads and refuses `Moved`
  if the checkout or branch is not where the plan read them. With a `key`, the
  outcome is written under it before the call returns.
- **Policy sits in the one variant that takes it.** Only `BranchTip` takes an
  `EditsPolicy`. The other variants refuse an edit on a path they write, as a
  fast-forward merge and a switch do. `BranchTip` on a `Current` checkout plans
  nothing to write; `Refuse` or `Carry` on an `Unknown` checkout refuses
  `StandingUnknown`, and on a branch rewritten under the checkout refuses
  `Rewritten`. A backend lacking a variant refuses it with `Unsupported`. No verb
  asks to set a checkout back: the set-back state is written only by a carry.
- **A set-back checkout is the detached form of `Behind`.** It stands detached at O
  with a checkout record naming the branch B. `BranchTip` accepts it with B as the
  branch and O as `files_at`, under every policy, and the bring's last step releases
  the set-back record inside its bracket. So the two drift verbs on a set-back are
  each one call, and no kill between two calls can forget B.
- **Edits.** `Refuse`: an edit on a path the bring writes refuses it. `Carry`: the
  edits are merged onto the new commit ([`vcs-carry.md`](./vcs-carry.md)).
  `SetAside`: a whole-state backup marked `SetAside` is taken first; then the paths
  the bring would otherwise hold are taken out (their edits are in the backup) and
  the checkout is brought to the tip, every other edit staying as an edit. Where no
  edit can be told from residue (`Unknown`, `Rewritten`) every difference is set
  aside. Untracked files are untouched unless the target writes where one stands
  (`InTheWay`, held under every policy).
- **What reads as residue.** For a `Behind` checkout, a path whose file and
  next-commit record both hold `files_at`'s content is the move's residue and is
  written; a path holding the tip's content in both is done; anything else is an
  edit, held under `Refuse` (`EditedAndMoved`) and merged under `Carry`. Two
  refusals keep their rules:
  - **A branch moved to a commit that does not contain `files_at`** (rewound or
    rewritten from elsewhere). The checkout's files may hold commits no branch
    reaches, and bringing it up would overwrite them. So `plan_bring` refuses
    `Rewritten { files_at, tip }` under `Refuse` and `Carry` whenever the files
    differ from the tip, and the landing and sync guards refuse with it.
    `BranchTip { SetAside }` is the exit: it first keeps `files_at` as a backup when
    no branch reaches it, then takes the `SetAside` backup and brings the checkout
    clean to the tip; both backups are reported.
  - **A move taken in part.** When a moved path already holds the tip's content in
    both records, a moved path that still holds `files_at`'s content in both cannot
    be told from the operator's return to it: each such path is `held: TakenInPart`
    under `Refuse` and `Carry`, and `SetAside` is the exit.
- **`Unknown`** (no entry, tracked edits): `BranchTip { SetAside }` takes the
  backup and brings the checkout clean to the tip, and taking back what was set
  aside brings the differences back as edits. `TakeFilesAsEdits` records that the
  files stand on the tip, so every difference reads as an edit from then on; it makes
  any residue of a past move look like an edit, so it is for a named consent.
  `TakeFilesAsEdits` on a clean checkout (`Current { recorded: false }`) needs none:
  the files equal the tip, so recording that is true. Inside the call the backend
  checks that no tracked edit stands, else refuses `Moved`. "Clean" excludes a
  `NotCompared` edit: a path the VCS does not compare may hold anything.
  `rwv doctor --fix --take-files-as-edits <checkout>` is the one verb that asks for it: for each
  named checkout of the workspace it runs in whose drift read as `CheckoutUnrecorded`, in
  `record_unrecorded` (`src/check.rs`). It runs before the repairs, so the findings that
  follow read the checkout as `Current`. The backend holds the checkout, passes
  `take-files-held` between its checks and the ref write, and refuses `Moved` for
  any other standing.
- **`Advance`** moves the branch the checkout stands on as one VCS command where the
  VCS has one (git: a fast-forward-only merge, after the backend's own ancestry
  check).
- **`Rewritten`** moves a branch to a rewrite of its tip that a record names, and
  brings the files along in one bracketed step, so a kill between the record and the
  move leaves the record naming the new tip and the continue redoes the move.

## `commit`

`commit` (`CommitWhat::Paths`, `AllEdits` or `Composed`) is refused when the checkout
is stopped, interrupted or busy, does not stand `Current`, or is not on the branch and
tip `seen` shows. With a key, the new commit's id is written into that operation's
record before the call returns. The VCS's own commit command runs, so its hooks run;
the backend checks the branch and tip just before, and the effect is read after, so a
hook's move or a racing commit shows in the effect, and if the new commit's parent is
not the planned tip the outcome is `Refused { Moved }` with that effect.
`commit(AllEdits)` takes whatever the working copy holds at that moment, as `git
commit -a` does. `Composed` concludes a `Conclude::ByCore` integration standing under
the same key, and refuses anywhere else; every other `CommitWhat` refuses `Stopped`
while such a result stands.

The marker records the intended parent, the intended tree (computed before
committing, on a private copy of the index with the paths added) and the message.
`recover` takes a tip whose parent, tree and message are those as the commit's own,
with or without a key, so `rwv lock --commit` killed after the commit and before the
marker's removal finishes with no flag. A tip whose parent is the start but whose tree
differs (a hook changed what was committed) is not recognized: `recover` refuses
`Moved`, and `--abandon-interrupted` removes the marker and moves nothing.

## `integrate` and `resume`: replay, merge, copy

`Integration` (`src/vcs/integrate.rs`) takes other work into the branch the checkout
is on, or into a detached HEAD: `Replay` (commits replayed onto another commit),
`Merge` (a commit merged in, never a fast-forward, in either parent order) and `Copy`
(commits copied onto the tip). Each moves that one pointer only and leaves what it
rewrote in the record under its key.

- **A result that holds a conflict anywhere is `Stopped`**, in the working copy or
  recorded in a commit of the result. Core never relocks, advances or reports success
  from a `Stopped`.
- What was rewritten is the backend's record under the key (`Rewrites`: a map from
  each commit taken in to the commit it became, the commits written, and `complete`),
  across every stop, resume and process. The git backend keeps it with an `--exec`
  line after every pick that appends the pair (commit replayed, commit made) to a file
  in the checkout's private state (`start_replay_record` and `read_pairs`,
  `src/git/replay.rs`), and folds those pairs into the record. A skipped pick appends
  its pair too and reads as dropped.
- **Conflict sides are in rwv's terms**: `yours` the branch the checkout is on,
  `incoming` the side taken in. Each side is the VCS's id for that version's content;
  `kind` comes from the conflict's shape and is `Other` with the backend's word for
  what it does not map.
- **`resume`** continues the stopped operation and serves every kind of `Stopped`: the
  VCS's own, and rwv's (a stopped carry, a set-back checkout). A path still
  `Unresolved` returns `Stopped` again, naming the paths. There is no seam call that
  cancels a stop: the way back from a VCS stop is `rwv abort`'s restore (its cancel
  line), which keeps the operation's tip and edits first; the way back from a carry is
  `restore_backup(Whole)`. `resume` refuses `Moved` unless the checkout is in the stopped
  state `seen` shows.
- **Finished or canceled outside rwv.** The operator may end a stopped replay with the
  VCS directly. Because the `--exec` lines are in the VCS's own plan, a hand continue or
  skip keeps recording every pick, so the record is complete: core reads `record(key)`,
  reports "finished outside rwv", and relocks as usual. A hand abort leaves the branch
  at the step's start with nothing recorded past it: the step was not done, so
  `--continue` runs it again ("canceled outside rwv; replaying again"), and `rwv
  abort` reads the target as untouched. Both are ordinary outcomes and need no flag.
  Only a result the record cannot account for (`complete: false`) refuses the relock. An
  operator reaches that by editing the plan to add or reorder commits, deleting the
  record file, or leaving commits the replay did not make; a kill alone reaches it in
  one window, between the VCS moving an `--exec` line to its done list and the append.
  The outcome is safe (the relock refuses; nothing is lost or misrecorded); then core
  offers `rwv abort`, or the named flag `--take-as-finished`, which re-reads the branch
  and replans the relock from it, taking the operator's result as the integration's.

## Backups: keep, read, restore

`keep_edits` backs up the working copy's whole state (both records where the VCS keeps
two) before a destructive verb; it returns `None` where nothing differs from the commit
the files stand on, and writes only the backup. `conflicts` reads the recorded conflicts,
sides and kinds in rwv's terms. `uncompared` says which of some paths the VCS does not
compare with what it records, since a backup of the working copy would not keep them.

`read_backup` serves `rwv restore-point show`: the list of paths the backup holds and how each
differs from what stands, or one version printed as this checkout would write it. It
writes nothing and needs a checkout, not only a store, because what "differs" and "as
written" mean depend on the checkout.

`restore_backup` serves `rwv restore-point restore`: a checkout write under the bracket that
first keeps what stands as a new backup (marked `KeptBeforeRestore`), then writes the
named versions. With `merge`, each is merged onto what stands with the backup's first
parent as base, by the carry's own engine. A path whose current entry the VCS does not
compare is never written and is returned in `left`; a path standing conflicted refuses
unless named with `resolve`. `Whole` puts back every path, removes what the backup's
next-commit record lacks, and stands the checkout detached at the backup's first parent;
when the backup was taken on a branch it then writes a set-back record naming that
branch, and when it was taken on a detached checkout it writes none: the checkout is a
plain detached one, as it was.

`restore_backup` refuses an interrupted checkout and one stopped in the VCS's own
operation, like every write, with one exception decided inside the backend: **`Whole` of
the very backup a standing carry's marker or record names is that carry's walk-away**,
accepted in every state of the carry and carried out under one marker. Core calls the
one operation for `rwv restore-point restore <repo> <backup> --whole` whatever the state. A
carry's stop that waits on a hold is not an operation in progress, so `Paths` restores
are accepted under it. `Whole` of any other backup while a held carry stop stands refuses
`Stopped`, naming the carry's finish and its walk-away. Over a set-back, `Whole` of any
backup replaces the set-back record inside its bracket.

## Making and removing linked checkouts

`LinkedCheckouts` (`src/vcs/capability.rs`) brackets a checkout's creation and removal in
the store's shared state, since a create killed before its registration has no registered
checkout to carry the marker. The marker of a create or remove stands under `rwv-linked/`
in the store's shared state, keyed by the checkout's path, and `StoreView.linked_writes`
lists every one with its `interrupted` or `busy`.

The jj engine keeps no marker for a create. It registers the checkout locked, and the lock's
reason, in rwv's own words, holds what a marker would (`src/jj/making.rs`). The words are the
sign and the lock is not: they are read whole or taken for somebody else's reason, and once the
checkout is whole the lock goes. A checkout without them is whole, however it looks.

The words stay until the `post-checkout` hook has ended: until then other verbs find the
checkout busy, and an operation killed there still learns of the checkout. So a person can
move HEAD in a whole checkout that has them. Whether it is whole is therefore read from its
index and from HEAD's log, which says that HEAD once went to the branch, and not from where
HEAD stands. A create cut short before that, whose HEAD somebody moved, is never written to:
`recover` leaves it, and where no operation is to finish it, names the `git worktree unlock`
that ends it.

- **`create_checkout`** makes a checkout at a directory where nothing stands, born on a
  branch found or minted for it or detached (`Birth`). Its files are all written by the
  backend (`CheckoutFiles::Written`), or placed first by the caller where it can, the
  backend writing the rest and verifying each placed path (`CheckoutFiles::Placed`, and
  `CheckoutOps::place`). A VCS step that fails having written nothing leaves nothing; one
  that fails having written part of the checkout leaves its marker with the failure, for
  `recover`.
- **`remove_checkout`** keeps first, in one reported backup, what the checkout holds that
  no branch does: its edits, its next-commit record, and a detached HEAD's commits no
  branch reaches. Every verb that removes a checkout has already refused or taken the
  operator's consent to discard, so the call takes no consent of its own but for what a
  repository nested in the checkout holds that no remote has, which no backup keeps: it
  refuses `HoldsNested` over one, unless the caller names it to
  `remove_checkout_letting_go`. It refuses `Interrupted` and `Busy`.
- **`repair_registrations`** is one atomic write per variant of `RegistrationRepair`
  (`DropGone`, `ReleaseHold`, `Reattach`, `RegisterInPlace`, `RecordMoved`), each
  re-checking inside the call that the registration is still as it was read. Reopen the
  handle of the checkout named after any repair but `DropGone`.
- **`LinkedCheckouts::recover`** finishes or abandons a create or remove a kill
  interrupted, under the registration's hold, refusing `Moved` where the checkout's HEAD
  left where the call read it and `Busy` while the VCS process the call started still
  runs.

## Step tables and pause points

Every bracketed operation is a sequence of steps, and each step that writes is followed by
a test pause point (`crate::test_pause::point`, read only with the `test-pause` feature)
named `<operation>-<step>`. The kill matrix (`tests/kill_matrix/`) kills each verb at each
pause point it passes and checks what the continue and the abort do afterward;
[`testing.md`](./testing.md) says how it is run. A step that writes more than one path
records its progress in the marker, one durable replace per phase, never per path.
