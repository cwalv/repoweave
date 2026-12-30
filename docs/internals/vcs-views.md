# Handles, views and freshness

> **Implementation, not interface.** Nothing in this document is a stable
> surface: the structures described here may change without notice, and
> operating on them directly — with shell tools, file edits, or git commands
> against rwv-managed state — is not supported. Operations on or between
> workweaves go through rwv verbs. If you need an operation no verb provides,
> that is a UX gap: file it rather than working around it at the file level.

How core reads what a VCS holds, how long an answer is good, and how a failure
reaches it. The traits and their methods are in `src/vcs.rs` and `src/vcs/`,
and the method inventory is the table in `tests/source/seam_surface_test.rs`.
The writes that act on what is read here are in
[`vcs-store-writes.md`](./vcs-store-writes.md) and
[`vcs-checkout-operations.md`](./vcs-checkout-operations.md); the rules a
bracketed write keeps against a kill are in
[`vcs-checkout-writes.md`](./vcs-checkout-writes.md).

The seam answers states, not questions: core holds a read, passes it down, and
knows from the rules below how long it is good. Core never sequences a VCS's
mechanism, and never reads a VCS's wording.

## Handles

`Vcs::open` and `Vcs::open_store` (`src/vcs/handle.rs`) resolve once: the
checkout's directory, the directory where the VCS keeps that checkout's own
state, and its store. A handle remembers those paths and nothing read through
them. Every view read and every operation runs the VCS against them at that
moment.

- **One `Store` per store.** The backend keeps a per-process registry keyed by
  `StoreId`, the file identity of the store's directory (volume and index,
  else the resolved spelling), so two spellings of one directory are one key.
  Two checkouts of one store opened in a process share one `Store`, and with it
  one history memo. On each `open` the registry entry is checked against the
  store's recorded location and replaced on a mismatch, so a reused inode does
  not revive an old `Store`.
- **A directory that is no checkout.** A missing or unreadable checkout is
  `VcsError::Open` with `OpenFailure::NotACheckout` or `Unreadable`. A
  directory inside another checkout is not a checkout: core names the
  directory, never the enclosing repository.
- **A store home replaced in place** is read at the same paths, so its views
  describe the new repository. Every write compares against what core planned
  and refuses, since the planned ids are not the new repository's.
- **A linked checkout whose pointer changed** is found on every read and write
  by reading the pointer, with no process: the call refuses `Why::Replaced`,
  and core reopens (`CheckoutOps::private_dir`).
- **Readiness** is read once per process from `Vcs::identity` and refused at
  verb entry, naming the tool and its floor. A tool that vanishes mid-verb is
  an error of the call that met it.
- **Which backend.** Core takes a member's backend from the member's declared
  `type` (`vcs_for`, `src/vcs.rs`). The operation record journals each repo's
  backend type, so abort and resume never probe.

## The checkout's view

`CheckoutOps::view` returns a `CheckoutView` (`src/vcs/view.rs`): a plain value,
`Clone + Send + Sync`, describing one moment. Every field is always present,
and an empty list means none.

| Field | Meaning |
|---|---|
| `on` | `On::Branch { name, tip }` (`tip` is `None` before the branch has a commit) or `On::Detached { at }`, from a machine answer that cannot be confused with a branch name |
| `standing` | Where the files were last brought: `Current { recorded }`, `Behind { files_at }`, or `Unknown` |
| `edits` | The differences between the files, and any second record the VCS keeps of them, and the commit `on` names. An `Unresolved` edit carries its conflict's kind. `marker_lines` holds the conflict-marker lines of what is recorded for the next commit, read only while an operation is stopped |
| `stopped` | An operation stopped for the operator: the VCS's own, or one of rwv's own stops read from the checkout's record. `moves_when_done` is the branch it moves when it ends |
| `interrupted` | One of rwv's own writes whose marker stands with no live holder |
| `busy` | The checkout is in use: by a live rwv call, by a VCS process a killed call left running, or by the VCS's own mark |

The two reads behind a view are separate processes. A move between them yields
a pairing that never existed, which every write catches by its comparison and a
read-only verb reports, as two consecutive VCS commands would. The git backend
reads with `--no-optional-locks`, so reading a view never takes `index.lock`.

### Standing

`standing` has one source: the VCS's own record of the moves the checkout made
(git: the checkout's `HEAD` log read newest first, `files_last_brought_to` in
`src/git/view.rs`). Every operation that writes the checkout's files appends to
that record the commit it brought the files to, inside its kill bracket, after
the files are written. A move the operator makes in the checkout with the VCS
appends to it too.

- `Current` when the newest entry is the commit `on` names. `Behind` when it
  names another commit: whatever moved the branch, the files were last brought
  to that other commit. A branch that moved from another checkout leaves the
  record alone, so this is how a move made elsewhere shows.
- **No entry.** When the record holds none (expired, or recording disabled) and
  the checkout has no tracked edit, the files provably equal the commit and the
  answer is `Current { recorded: false }`. A checkout with no entry and tracked
  edits is `Unknown`, since its edits cannot be told from a past move's residue
  (`Unknown::RecordLost` or `RecordingOff`). Losing the record is ordinary: a
  garbage collection in any checkout of the store expires every checkout's log
  entries once they age out. A lost record with differences refuses as
  `CheckoutUnrecorded` (`src/check.rs`), whose exits set the differences aside.
  `BringTo::TakeFilesAsEdits` records that the files stand on the tip, so every
  difference reads as an edit from then on.
- **Recording a clean unrecorded checkout.** A `Current { recorded: false }`
  checkout is recorded as housekeeping: every verb that leases its workspace
  (the landing's guard for its target's workspace, and `merge_upstream::Op::begin`
  for the checkouts a take-in may move) brings it `TakeFilesAsEdits` with no
  consent, in `src/unrecorded.rs`, and says so in one line. The write is never
  a reason the verb fails: one that cannot be made is named and the checkout
  left as it was. It never records over a `NotCompared` edit, since such an
  edit makes the checkout `Unknown`, and the backend refuses the write where a
  tracked edit stands as it is made. `rwv doctor` reports such a checkout as
  `checkout-unrecorded-clean`, and `--fix` records it the same way.
- **A bare ref write in the checkout.** Every git command that moves HEAD
  writes a message with its entry; plumbing run with no `-m` (`git update-ref`
  of the checked-out branch, `git symbolic-ref HEAD`) writes an entry with none,
  and writes no file. On a branch, such an entry naming the commit it moved
  from is passed over, and the files stand at that commit: `Behind`, as for a
  move made from another checkout. An entry with no message that names no
  earlier commit (`git worktree add` writes one) is where the files were
  brought.
- **Moves that append without moving files.** An in-checkout ref write with a
  message, a soft or mixed reset, or a switch to the branch it is on after that
  branch moved elsewhere appends an entry naming the branch's tip without
  writing files. The checkout then reads `Current`, and the difference reads as
  edits, as the VCS's own status shows it.
- A detached checkout reads `Current`: no move made elsewhere moves a detached
  head, and a bare ref write of its HEAD is read as its own move.
- **rwv's own entries.** Where an operation verifies its own move from the log,
  it reads only the entry it wrote, identified by its message and value, never
  the newest entry, so an operator's commit made after it is not read as a race.
  No rule reads an entry's message text to decide state; standing reads only
  whether an entry has a message at all.
- A backend whose branches cannot move under a working copy answers `Current`. A
  backend that keeps its own record of which branch a working copy is on
  answers `Behind` when that branch moved elsewhere.

### Stops, interruptions and busy

A stop of rwv's own whose checkout no longer stands where the stop left it is
not a stop: the view reads `stopped: None`. A marker whose operation is live reads `busy`, never
`interrupted`; it reads `interrupted` only when its hold can be taken and the VCS
process it names has exited. The rules that decide this are in
[`vcs-checkout-writes.md`](./vcs-checkout-writes.md).

## The store's view

`StoreOps::view` returns a `StoreView` (`src/vcs/store_view.rs`): the store's
branches with their upstream and publish facts, its remotes with the copies last
fetched, the checkouts it has registered, what rwv keeps in it (`Kept`:
savepoints, backups, records and unclaimed refs), every ref none of those
holds (`others`), the roles of its remotes, and the linked writes whose marker
stands.

- `Registered.holds` is the branch a checkout has checked out, or the branch an
  operation stopped there moves when it ends, or the branch an interrupted
  marker names. A store write that would move, rename or delete a held branch
  refuses, and the branch moves only through the checkout holding it.
- `others` and `Registered.at` exist for the two questions that ask about every
  ref a store holds: what removing a store loses that no remote holds, and which
  refs of one store another store's refs do not reach. Both are core functions
  over a view and `History`. A ref naming an object that is no commit counts as
  held whatever the remotes hold: the rule refuses more than the VCS's own object
  walk would, never less.
- A backup's kind has one discriminator, the mark persisted in its name; no
  other fact decides it. Whether a backup may be dropped is not in the view: only
  the backup verbs read it (`StoreOps::guard_backups`).

## History

`StoreOps::history` answers facts about commit ids (`src/vcs/history.rs`):
`relation`, `merge_bases`, `commits` of a `Range`, `file_in_each` (one path
in many trees), `files_at` (many paths in one), `held` (which of many ids the store holds), `files`,
`changed_paths` and `patch_equivalents`. Every argument is an id, and an id names
its content in any store, so an answer is a fact about ids, true wherever it was
read. `diff` is the one answer shaped by more than the ids: the change between two
trees as the VCS shows it to the operator, under the operator's own diff
settings, so it is printed and never judged, and never memoized.

- The backend memoizes answers for the life of the `Store` and batches within a
  call. No VCS child outlives the call that started it: a reader held open per
  store keeps the store's pack files open, and on Windows that refuses deleting
  the store's directory.
- An id the store does not hold answers `VcsError::NotInStore`, and the answer is
  never memoized. Core never infers from a memoized answer that a store holds an
  id: presence matters only to writes, and writes ask the VCS.
- A question about which refs exist ("commits no branch reaches", "unpushed") is
  a `Range` whose `excluding` core fills from the `StoreView`; a question about
  every ref fills `to` too. Where one store asks of another, a tip the other lacks
  answers `NotInStore`, which core reads as "not reached", never as a failure.
- The git backend reads with `GIT_NO_REPLACE_OBJECTS=1`, and rwv never writes
  replace refs. A shallow store's memo is dropped on every fetch, since a fetch
  can deepen it.
- `display_names` and `resolve` are not history: display names are answered
  from the `StoreView` the verb holds, and a spelling is read where the operator
  stands.

## Freshness: what core may assume

`Views` (`src/views.rs`) holds what one verb has read: one `StoreView` per store
and one `CheckoutView` per checkout, each read the first time the verb asks and
kept from then on.

1. **A view is a fact about the moment it was read.** Core keeps it and passes it
   down; nothing refreshes it behind core's back.
2. **Every write states what it was planned against**, and the backend checks it
   inside the same call, after taking the hold. A mismatch writes nothing and
   refuses `Why::Moved` with what stands now.
3. **The mover owns the new state.** Every write returns an `Effect`, which core
   applies to its `StoreView`; a checkout write also returns the checkout's view
   read after it. Core does not re-read after its own move.
4. **Core's own file writes are accounted for by type.** A file core writes inside
   a checkout (`rwv.lock`, integration outputs) goes through
   `Views::write_in_checkout`, which takes the checkout's view by value and
   returns a `Written` in its place. `Written` offers no edits, so code that would
   judge edits after its own write does not compile until it re-reads.
5. **One `StoreView` per store per verb**, read before the verb fans out, with the
   effects of writes through any checkout of the store applied to it.
6. **Views do not cross processes.** The operation record journals ids, names,
   keys, intents and backend types, never views. A `--continue`, an `abort` or a
   new verb opens handles and reads views afresh.
7. **A read-only verb reports the moment it read.** Another process moving
   something afterwards is parity with the VCS's own status.
8. **Waiting is a phase boundary.** After any wait during which another process
   may act (a claim, a lease or a hold wait), the verb starts new `Views` before
   it plans.
9. **History answers are facts about ids**; display names and `resolve` are not
   history and are never memoized.

A write compares only what its outcome depends on: an untracked file appearing
elsewhere does not refuse it. The compare of each write is stated on its method
and carried out in the backend: a bring compares the branch, the tip, the
standing and the edits on the paths it writes; a commit, an integration and a
resume compare the branch, the tip and a `Current` standing; a branch move
compares the tip and that no checkout holds the branch; a savepoint filing
compares each entry's branch, tip and standing; a restore compares each target
against its plan line; a drop of a backup needs a `DestroyProof` and refuses
while a marker or record names it.

**The guard window.** Between the backend's re-read and the VCS's own write is a
window: the VCS checks its lock and moves refs by compare-and-swap, but its
commands write files after their own read. Another process acting in that window
is parity with the same command run by hand. What rwv adds is that it notices:
the read after the write is compared with the intent, so core applies what
happened and does not record the intended move. Another rwv call cannot act in
the window: it meets the hold.

**What a stale view can do.** It can make core plan a write that then refuses, or
make a read-only verb report the moment it read. Outside the guard window it
cannot make a write act on a state other than the one planned. It cannot hide a
kill: an interrupted checkout refuses every write until `recover`. And a live call
cannot be taken for a kill: its hold reads `busy`.

**Parallel fan-out.** Each task gets one checkout and the branches that checkout
holds, and writes only those. Several tasks may write one store at once, each to
its own checkout and branches: every such write is a compare-and-swap on refs no
other task touches, and a store-wide write (`file_savepoints`, `drop_savepoints`,
`fetch`) never runs inside a task. Tasks return views and effects, which core
applies after joining. The per-store history memo is shared and mutex-guarded;
each task's checkout hold is its own.

## Failures

Every call returns `Result<T, VcsError>` (`src/vcs.rs`): one channel for every
way a call ends short. Its variants are `Open`, `NotInStore`, `Refused`,
`Failed`, and the named conditions a caller reacts to without reading text:
`RebaseConflict` (an operation stopped on a conflict), `MidOperation`,
`HookRejected`, `UntrackedCollision`, `CheckoutUnrecorded`, `BranchRewritten` and
`MoveTakenInPart`. `VcsErrorKind` is their published tokens, and each has an entry
in the VCS-errors reference.

- `Refused` carries a `Why` (`src/vcs/bring.rs`: moved, held by a checkout,
  stopped, interrupted, busy, edits held, not a fast-forward, hook refused,
  standing unknown, rewritten, replaced, unsupported, ambiguous), `now`, what the
  backend read when refusing, which core uses in place of its old view, and an
  `effect`, what happened before the refusal, which core applies.
- `Open` is a directory that is no checkout or whose records do not read.
  `NotInStore` is an id the store lacks.
- `Failed` carries the backend's account for the operator and is never matched by
  core. `ran` says whether the VCS ran and answered with a failure, as against a
  failure to run it or to read what it said. A backend may read a `ran` failure as
  an answer (git: a non-zero exit from a query means "absent" or "false"), never
  one that did not run; without the distinction a store whose contents could not
  be read would answer as holding nothing, which fails open.
- A spelling that names nothing is no failure: `resolve` answers `None`, and core
  refuses `revision-not-found` from its own register. A spelling that more than
  one ref answers to with different commits refuses `Why::Ambiguous`, naming each
  meaning by its full spelling and the commit it names.
