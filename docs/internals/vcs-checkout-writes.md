# Checkout writes: the bracket, the hold and recovery

> **Implementation, not interface.** Nothing in this document is a stable
> surface: the structures described here may change without notice, and
> operating on them directly — with shell tools, file edits, or git commands
> against rwv-managed state — is not supported. Operations on or between
> workweaves go through rwv verbs. If you need an operation no verb provides,
> that is a UX gap: file it rather than working around it at the file level.

The rules a write of rwv's own to a checkout keeps, so that a kill at any point
leaves a state the next verb can read, finish or put back. They bind the `Vcs`
seam (`src/vcs.rs`, `src/vcs/`) and its git backend (`src/git/`). The trait
inventory is [`vcs-backend-contract.md`](./vcs-backend-contract.md), and the
principle that VCS-specific knowledge lives behind the seam is
[`vcs-as-seam.md`](./vcs-as-seam.md). The records an operation journals are in
[`op-state.md`](./op-state.md), and the one liveness primitive the hold uses is
in [`concurrency.md`](./concurrency.md).

## Which writes are bracketed

A write that changes a checkout's files, its attachment or its standing in more
than one VCS write is **bracketed**: it takes the checkout's hold, publishes a
marker, runs its steps and removes the marker. The bracketed operations are the
variants of `Operation` (`src/vcs/view.rs`) that write a checkout: `BringUp`,
`Advance`, `Switch`, `Detach`, `Carry`, `SetAside`, `Commit`, `Replay`, `Merge`,
`Copy`, `Resume`, `Restore`, `CreateCheckout` and
`RemoveCheckout`. `CreateCheckout` and `RemoveCheckout` keep their marker and
hold in the store's shared state, beside the registration they write
(`src/git/linked.rs`).

A call whose only write is one atomic VCS write takes the hold and writes no
marker: a kill leaves it done or not done. A call that writes only a backup ref
is not bracketed.

## The frame

Every bracketed call runs the same frame, implemented in `src/git/bracket.rs`:

1. **Hold.** `CheckoutHold::take` takes the checkout's hold. A live holder is
   waited on for `CLAIM_WAIT` (`src/durable_file.rs`), then the call refuses
   `Why::Busy(BusyBy::Rwv { .. })`.
2. **Compare.** The call re-reads the checkout and compares it with the view
   its plan was made from; a difference is `Why::Moved`, and nothing is
   written.
3. **Mark.** `Bracket::mark` publishes the `Marker` (file `rwv-marker`, written
   whole by `durable_file`'s replace): the operation, its record key where it
   has one, the standpoint it started from, its `Intent` (the targets and what
   finishing or undoing needs), and later its phase, progress and the process
   group of the VCS process it runs. The marker is never the only root of what
   it names: everything it names is reachable from a ref in the store's shared
   namespace before the marker is published, since a private file is no
   reachability root for another checkout's garbage collection.
4. **Steps.** A multi-path write records its progress in the marker, one
   durable replace per phase and never per path. Each VCS process runs through
   `Bracket::git`, whose process group or job the marker names before the VCS
   runs.
5. **Result.** The result goes into the operation's record under its key, or
   the outcome or stop into the checkout's record.
6. **Unmark.** `Bracket::unmark` removes the marker.
7. **Release.** The hold drops with the `Bracket`; the kernel drops it when the
   process dies.

A kill between 3 and 6 leaves the marker with no live holder, which the next
view reads as `interrupted`. A kill between 6 and 7 leaves nothing.

### A step that fails without a kill

An operation whose undo is one write undoes only what it wrote itself, and only
where that still stands as written; it never moves anything back over a state
it did not write, so a commit another process made in the window stays. Where
everything it wrote still stands, it undoes it, removes the marker and returns
`Refused` with the effect of whatever did change. Where something it wrote has
since changed, it undoes nothing, records `StepFailed` in the marker (the paths
not at their target and the VCS's own account, shown and never matched),
releases the hold and returns `Refused` with `Why::Interrupted`: the checkout
then reads `interrupted` with `failed`, and `recover` decides.

The reason (`NotFastForward`, `HookRefused`, `Busy`, ...) comes from the
backend's own checks and a read after the failed step. The VCS's wording is
never parsed, and a failure the backend cannot classify is `Failed`.

A carry never undoes. Its undo would be a second multi-file write, itself
killable, so every failed step of a carry leaves its marker with `failed` and
`recover` finishes it forward (`src/git/carry_plan/`).

### Stopped is not interrupted

When a step stops for the operator, the operation's result step records the
stop and the unmark step removes the marker. A kill between the VCS stopping
and the unmark leaves both, and `recover` then finishes, which for a stopped
step means leaving it stopped: `recover` never cancels a stop. A VCS stop with
conflicts recorded is a stop whichever step the marker names, and `recover`
records it as one and leaves it.

How the VCS process ended does not tell a stop from a kill: on Windows a
killed process exits with a code, as a stopped one does. An integration or a
resume whose process ended unsuccessfully with its operation standing is a
stop only by the marks a stop leaves: a conflict, standing or resolved by a
recorded resolution (git lists it under `Conflicts:` in `MERGE_MSG`); for a
rebase, a commit it
stopped at (`stopped-sha`), a step it put back to run again, a `break`, or a
failed `exec` that is not one of rwv's own (those open with `: rwv;`); for a
cherry-pick, a commit with nothing left to copy. With none of these it was
cut short inside a step, and the bracket records `failed`, as for a process
killed by a signal (`ended_cut_short` in `src/git/integrate.rs`).

### While a write is interrupted

Every write on that checkout except `recover` (and `rwv restore-point restore
--whole` of a carry's own whole-state backup, its walk-away) refuses with
`Why::Interrupted`, whatever else the view shows, `stopped` included. So do
restore lines and store writes on a branch the checkout holds: the branch an
interrupted marker names counts as held.

## The hold

`src/liveness.rs` is the one liveness primitive. The hold is a file in the
checkout's private state (`rwv-hold`, `HOLD_FILE` in `src/git/bracket.rs`),
created on first use and never removed, so no reader meets a replaced file.
`LinkedCheckouts` brackets use one hold per registration in the store's shared
state.

- **Writers** take it exclusive with `liveness::try_hold` and keep it until
  after they remove their marker. The descriptor is close-on-exec and no child
  inherits it, so nothing a VCS command or its hooks start can keep it: an
  inherited descriptor stays held by a hook's background job, and by a detached
  garbage collection, after the command returns.
- **The writer** (`src/writer.rs`) writes no marker. It takes the same hold, in
  every checkout its plan or an open entry changes and in no other
  (`src/writer/holds.rs`), after its stores' claims and before it looks again,
  and never waits for it: a busy one refuses the command before anything is
  written. It lets go once the entry is closed.
- **Readers** take it shared (`liveness::try_hold_shared`) only when a marker
  stands, and release at once. Two readers never make each other read busy, and
  a reader never blocks a live call. An exclusive holder reads
  `Busy { by: BusyBy::Rwv { operation, holder } }`. Where the hold is free, rwv
  is gone, and the group rule below decides between `BusyBy::LeftRunning` and
  `interrupted`.
- **What counts as the operation.** An operation is live while the rwv process
  running it runs, or while a VCS process it started runs. A process those
  start and leave behind (a hook's background job, a detached `gc --auto`, a
  credential or fsmonitor daemon) is not the operation: git releases its own
  locks when git exits, whatever its hooks left running.
- **The VCS process a dead rwv left running.** On Unix every VCS process a
  bracketed call starts leads its own process group, and the marker records
  that group before the process runs git: the child waits on a handshake pipe
  (`HANDSHAKE_FD` in `src/git/bracket.rs`) and exits without running git if rwv
  dies first. A reader that took the hold asks `group_leader_runs(pgid)` for
  the group the marker names: a leader still running reads
  `BusyBy::LeftRunning`, and `interrupted` only once it has exited. Members
  other than the leader do not count. On Windows each VCS process runs in its
  own job object with kill-on-close, cleared when the process exits normally.
- **What the group record costs to disk.** The marker's group names a process
  that no power loss outlives, so the publish that records it is a refinement
  (`durable_file::replace_refining`): the bytes reach disk before the rename,
  so a power loss shows the marker whole, and the rename is not forced, so it
  can show the marker as it stood before the process started. That marker is
  an interruption with no live group, which is what the reader would have
  concluded anyway. The group is cleared in memory when the process exits and
  leaves the disk with the next publish of the marker, the next step's group
  or a phase or failure record; a rwv killed in between leaves a marker naming
  a group whose leader has exited, which `group_leader_runs` reads as gone.
- **A filesystem without advisory locks** (`liveness::Hold::Unavailable`). The
  marker names its holder's pid and host (`liveness::holder_body`); a holder on
  this host is shown gone by `liveness::holder_is_gone`, and one on another host
  is never shown gone from here and reads busy with `reachable: false`. The
  refusal says to rerun from that host, or `rwv doctor --fix
  --release-unreachable-claims <path>` where that host is gone.
- **`recover` takes the hold first** and keeps it for its whole run. It refuses
  `BusyBy::LeftRunning` while the recorded leader runs, and `BusyBy::VcsMark`
  while the VCS's own in-use mark stands, which the operator clears as the VCS
  requires (`Action::ClearBusyMark` names it).

## `recover`

`recover(seen, how)` is a write (`RecoverHow` and `Recovered`,
`src/vcs/bring.rs`). It writes no second marker: it takes over the one standing,
records in it that recovery is under way and how far (`Marker.recovering`), and
removes it as its own unmark step. A kill inside `recover` leaves that same
marker unheld, and the next `recover` continues from what stands, since every
finish classifies each component against the marker's start and intended end and
writes only what is still at its start.

- **`Resolve`** refuses `Why::Moved` if the checkout's branch or tip is not what
  the marker recorded at its start or intended at its end. Otherwise it finishes
  the operation where every input is in place. Where the operation cannot be
  finished (its target is gone), it puts the checkout back as the marker
  recorded, by the same per-path rule.
- **`Abandon`** is the exit when `Resolve` refuses `Moved` or cannot read what
  the marker names. It leaves the checkout as it stands, keeps in a reported
  backup everything the marker references that is still readable, and removes
  the marker. Core offers it only under a flag naming it
  (`--abandon-interrupted`), so no state needs a hand edit.
- **The per-path finish rule.** A finish of an operation that writes files
  classifies each path it plans against the marker's start (S) and intended (T)
  content, for each component (file, next-commit entry): at S it writes T; at T
  it is done; at neither it is left as it stands, kept in the finish's reported
  backup, and reads as an edit once the finish completes. It is never
  overwritten. A put back is the same with S and T swapped. A carry uses its own
  write rule instead, which also turns "neither" into a stopped-carry conflict.
- **A VCS's own operation is never continued by `recover`.** A replay, merge or
  copy killed inside one of the VCS's steps is recorded as a stop with
  `cut_short: true` and left for the operator, who continues it through the
  verb's `--continue` or cancels it. A carry is finished forward; a carry killed
  before any file write is `Recovered::NothingWritten`, and the verb plans again.
- **Putting the whole checkout back** from an operation's whole-state backup is
  not a `recover` mode. It is `rwv restore-point restore <repo> <backup> --whole`,
  a change of the writer's that takes the marker away with it.

Core reads one view and calls one operation. It never sequences a backend's
steps or reads its marker.

## Who recovers

One rule, two cases by key (`Interrupted.key`, `src/vcs/view.rs`).

- **Keyed.** An interrupted write whose key is `RecordKey::Op` belongs to that
  core operation. Only the operation's own `--continue` or `rwv abort` recovers
  it. `op_own_writes::finish` (`src/op_own_writes.rs`) is the one finisher: it
  takes up every cut-short write the operation's steps left, in the checkouts
  and linked writes its record names (each opened by the backend the record's
  `backends` names), before anything else the `--continue` or abort does. A
  `--continue` runs it only once the invoked verb and project match the record,
  so a wrong verb's `--continue` takes up none of another operation's writes.
  It goes through `Views::finish_interrupted` (`src/views.rs`), which finishes a
  write under the operation's own key and no other. A write of the operation's
  own that `recover` cannot finish (`Moved`, `Busy`) is named: the `--continue`
  refuses (`interrupted-write-moved`), naming `--abandon-interrupted` and `rwv
  abort`. Where no workspace of the weave holds the operation's record, nothing
  finishes the write: `rwv doctor --fix --abandon-interrupted` ends it, and `rwv
  doctor --fix` finishes a linked write as its marker says. `op_of_write`
  (`src/check.rs`) decides that, and a record or a workspace that cannot be read
  counts as one that may hold it. `rwv abort --discard-unreadable-record` ends
  the writes of the operation it drops through the same `end_cut_short`.
- **Keyless.** A write no core operation keys is recovered by a verb that makes
  writes of its kind there. `recovers_keyless` (`src/vcs.rs`) names the rows:
  every verb finishes a keyless `BringUp` as housekeeping, and `Advance`,
  `Switch` and `Detach` are one row, `Commit` its own. `Views::finish_keyless`
  applies it, and `Views::finish_own_in` picks the keyed or keyless finish by
  where the call runs. A removal outside any operation finishes a keyless
  `RemoveCheckout` (`workweave::remove_linked`).

Every other verb about to write that checkout refuses `Interrupted`, naming the
verb that recovers it. `recovering_verb` (`src/vcs.rs`) is that naming:

| Interrupted operation | Named verb |
|---|---|
| any, keyed | the operation's own `--continue` or `rwv abort`; `rwv doctor --fix --abandon-interrupted` where its record is gone |
| `BringUp`, keyless | `rwv doctor --fix` |
| `Advance`, `Switch`, `Detach`, keyless | `rwv switch` or `rwv update` |
| `Commit`, keyless | `rwv lock --commit` |
| `Carry`, keyless | `rwv doctor --fix --merge-edited-drift <checkout>`; its walk-away is `rwv restore-point restore <repo> <backup> --whole` |
| `SetAside`, keyless | `rwv doctor --fix --set-aside-edited-drift <checkout>`; its walk-away as above |
| `CreateCheckout`, `RemoveCheckout`, keyless | `rwv doctor --fix` |
| `Replay`, `Merge`, `Copy`, `Resume`, `Restore`, `Rewritten`, keyless, and `RestoreBackup`, which rwv 0.28 and earlier leave | `rwv doctor --fix --abandon-interrupted` |

So a verb in another seat that meets a carry interrupted in a checkout refuses
at its guard, naming the carry's verb and walk-away. It never finishes the carry,
and never leaves conflicts there that the operator did not ask for from that
seat. `rwv status` and `rwv doctor` without `--fix` report an interruption or a
busy checkout and name the verb; the doctor finding is
`CheckoutInterrupted` (`CheckoutInterruptedKind::Keyless` is fixed under
`--abandon-interrupted`, `InAnOperation` is report-only). `--abandon-interrupted`
is accepted by `rwv abort`, every `--continue` and `rwv doctor --fix`.

## Records

A write can leave an outcome core must see even if the process dies before core
prints it. The backend keeps it as a **record**, read by `StoreOps::record(key)`
and removed by `StoreOps::release(key)`. A record holds outcomes and stops; it
never decides liveness, which the marker and the hold do. Records have two homes
by `RecordKey` (`src/vcs.rs`):

- **`RecordKey::Op { op, n }`** is made by step `n` of a core operation and kept
  in the store's shared state (git: `refs/rwv/records/<op>/<n>`, a commit whose
  tree holds the record and whose parents keep what it names reachable). It lives
  while the operation's record exists. Core releases one after it has used it; an
  unreleased record of a finished operation reads as done until released, so a
  second run reports the outcome and does not redo the operation.
- **`RecordKey::Checkout { dir, id }`** is made by a write no core operation keys
  (a carry, a set-aside, a set-back). It is kept in the checkout's private state
  (git: `rwv-record`, `RECORD_FILE` in `src/git/checkout_record.rs`), at most one
  per checkout, so it lives exactly as long as its checkout. No verb in another
  workspace releases it. It is released by the call that consumes it inside its
  own bracket, or, for a done outcome, by the verb in that workspace that printed
  it.

One view (`CheckoutView.stopped`, `.interrupted`, `.busy`), one pair of
operations on a stopped or interrupted checkout (`resume`, `recover`), and one
pair on what an operation leaves behind (`record`, `release`) serve every
operation that can stop, be cut short, or leave an outcome.

## Abort

`rwv abort` plans every write on both sides before it makes any
(`StoreOps::plan_restore`, then `StoreOps::restore`, `src/vcs/restore.rs`); the
planning and what it blocks on are in [`op-state.md`](./op-state.md). The rules
that decide each target's line (`RestoreLine`):

- **The operation's own write is recovered first.** Abort takes up every
  cut-short write keyed to its own operation before it plans
  (`op_own_writes::finish_on_abort`). A target whose write it cannot finish, or
  that another operation or no operation owns, gets the line
  `RestoreLine::Interrupted`: abort restores every other target, keeps the
  operation record, and names the choice for that target, which
  `--abandon-interrupted` ends. A `Busy` line, a checkout another process
  holds, and a branch every holder of which is busy, is treated the same way:
  the others are restored, the record is kept, and the choice is the wait,
  after which `rwv abort` run again ends the operation.
- **A moved branch is put back from the tip the operation wrote.** A target at
  one of `RestoreTarget.wrote` (every tip the operation's journaled intents and
  records name, collected by `op_wrote` in `src/sync.rs` and matched literally) is
  the operation's to move back
  (`RestoreLine::MoveBack`), keeping the tip it leaves.
- **Foreign state is left standing and reported.** A target at any tip neither
  its savepoint nor `wrote` names is `RestoreLine::Foreign`: abort leaves it where
  it stands, and says so. A checkout attached as neither the operation's recorded
  move nor its savepoint was attached by someone else, and is left too.
- **A stop is the operation's own only by its key.** `RestoreTarget.own_stop`
  names the record key of the stop standing at a target. Where it is the
  operation's own, the checkout's current tip belongs to the stop, whether a
  commit typed there or an amend: the line is `RestoreLine::Cancel`, which keeps
  the tip and the edits in a whole-state backup first, then runs the VCS's cancel.
  A stop that is not the operation's, standing where no move is needed, is
  `LeaveStopped`; standing on a tip the operation wrote, it is
  `StoppedInTheWay`, and abort moves nothing until the stop is ended. A
  repository of a person's at, above or below a path the line would write is
  `RepositoryInTheWay`, and abort moves nothing until it stands elsewhere. A foreign
  line applies only where no own stop stands.
- **Edits are kept first.** The backup keeps only what a line would lose: edits,
  or a tip the operation did not write. A move back from the operation's own tip
  with nothing edited keeps no working copy.
- **Each write re-reads.** A line is executed under its checkout's bracket and
  only where the checkout still holds what the line expected; otherwise it is
  `LineOutcome::Changed` and nothing is written, so a rerun of `rwv abort`
  completes the rest.

## Attachment

What a checkout stands on is the `On` of the view held of it (`Views::on`):
a branch with its tip, a branch with no commit yet, or a commit with no branch.
A move that rests on it is a bring (`BringTo::Advance`, `Switch`, `Detach`),
planned from that view and refused under the checkout's hold, nothing written,
where the checkout no longer stands where the view read it. An advance takes a
`MoveWarrant`: a fast-forward, or a move off a tip a `BackupWitness` holds. The
kinds of move and the proof each takes are in
[`branch-model.md`](./branch-model.md).

## The record's schema

One number names one shape of the operation record in every tagged release, and
a build between two tags is not a release. The rule and the test that pins it
are in [`op-state.md`](./op-state.md).
