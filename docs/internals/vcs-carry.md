# The carry: moving edits onto a branch's new tip

> **Implementation, not interface.** Nothing in this document is a stable
> surface: the structures described here may change without notice, and
> operating on them directly — with shell tools, file edits, or git commands
> against rwv-managed state — is not supported. Operations on or between
> workweaves go through rwv verbs. If you need an operation no verb provides,
> that is a UX gap: file it rather than working around it at the file level.

A **carry** brings a checkout whose branch moved under it onto the branch's new tip
without losing the operator's edits: both records of the edits (the files and the version
recorded for the next commit) are merged onto the new commit outside the checkout, the
plan is anchored by a whole-state backup, the files and then the next-commit record are
written, and the checkout attaches to the branch. It is `bring(BranchTip { Carry })`
(`src/vcs/bring.rs`) with the git implementation in `src/git/carry_plan.rs` and
`src/git/carry_plan/write.rs`. A kill at any point is finished forward by `recover`
([`vcs-checkout-writes.md`](./vcs-checkout-writes.md)); one that cannot attach stops with a
`Hold`; the walk-away puts the whole checkout back from the backup.

Terms: C the checkout, G its private directory, B the branch it attaches to, O the commit
its files stand on, N B's tip when the carry reads it, K the whole-state backup, J the plan
(K's third parent), K2 the backup of what a finish replaced. The operator verbs are `rwv
doctor --fix --merge-edited-drift <checkout>` (carry), `rwv restore-point show` and `rwv restore-point restore
<repo> <K> --whole` (the walk-away).

## Where it applies

`Carry` is accepted by `BranchTip` only, on a `Behind` checkout (O = `files_at`, N the
branch's tip, B its branch) or a set-back one (O the commit it stands detached at, B the
branch its record names, N B's tip). A carry is keyless: it takes no operation's record
key. No verb carries on a switch, a detach or an advance, so those pairings do not exist.

`plan_bring` for a carry reads and writes nothing and holds nothing; `bring` takes the hold
and re-checks. The plan returns `writes` (every planned path) and `held`. A carry holds
nothing for a change recorded for the next commit. Refusals: `Unresolved` (a conflicted path
stands), `Moved` (B is gone, or moved), `HeldBy` (another checkout holds B), `Busy` with the
VCS's mark, `NotCompared` (a planned path the VCS does not compare), `InTheWay`, `Stopped`
(a checkout record stands), and a failure naming the snapshot. A marker refuses `Busy` or
`Interrupted`.

## Phases

The marker's phase field is the phase (`Phase` in `src/git/carry_plan/write.rs`); no log
entry decides it. The checkout's HEAD position at each phase is what `recover` compares
with, and anywhere else is `Moved`.

| Phase | HEAD | Checkout record | While the call runs / after a kill |
|---|---|---|---|
| before the backup | attached to B at N, files at O | none | busy / as before |
| backup written | as above | none | busy / as before; K is an ordinary carry backup held by nothing |
| `Planned` | attached to B | none | busy / interrupted |
| `Planned`, set back | detached at O | none | busy / interrupted |
| `Writing { written, planned }` | detached at O | none | busy / interrupted, with progress |
| `Written` | detached at O | none | busy / interrupted |
| `Attaching`, before the attach | detached at O (or N, resuming a held stop) | none | busy / interrupted |
| `Attaching`, after the attach | attached to B at N | none | busy / interrupted |
| `MovingOn { stands, to }` | detached at N | the carries done | busy / interrupted |
| `PuttingBack` | anywhere: it is the walk-away | as before | busy / interrupted (operation `RestoreBackup`) |
| ended attached | attached to B | `done`: the carries | `Current`; the report pending until printed |
| ended held | detached at N | `stop: Hold`, and the carries done | `stopped: Carry { hold }` |
| set back | detached at O | `stop: SetBack` (the branch B), and any carries done | `stopped: Carry { hold: SetBack }` |

A stop of rwv's own reads as stopped only while HEAD is detached where the record says (N for
a hold, O for a set-back); otherwise the view reads `stopped: None`. The marker names K and J,
and K's shared backup ref roots both before the marker is published. The marker and the record
store each backup's commit beside its name (`BackupRef`), as every marker and record that names
a backup does. A backup so named whose ref is gone while its commit is readable is
**unanchored**, listed in the view's `unanchored`: core makes it again (`anchor_backups`) before
`recover`, `resume`, a carry `bring` and the walk-away, `rwv doctor --fix` makes it again as
`unanchored-restore-point`, and status and doctor report it.

## Steps of a first run

The frame of [`vcs-checkout-writes.md`](./vcs-checkout-writes.md) with these steps. Every git
command for the carry runs in a controlled environment (private indexes through
`GIT_INDEX_FILE`, hooks suppressed on private indexes, split index and submodule recursion
off, stdin closed), each in its own recorded process group.

| Step | Write | Pause point |
|---|---|---|
| C0 | the hold taken; the checkout re-read and compared with `seen` | |
| C1 | backup K, with J as its third parent, written create-only under the shared backup namespace; K, J and everything they name are then confirmed present (a concurrent prune may have removed unreferenced objects before K anchored them: then drop K's ref and start over) | `carry-backup` |
| C2 | marker, phase `Planned` (names the branch, O, N, K, J) | `carry-marked` |
| C3 | set back: HEAD detached at O | `carry-set-back` |
| C4 | marker phase `Writing { 0, n }` | `carry-writing` |
| C5 | the files, from a private index built from the snapshot of the files with every planned path set to its target; then verified for the paths it wrote | `carry-file-<k>` (test only) |
| C6 | the next-commit record, flags and stat data, **one locked write**, and K2 when a path under rule 3 below is written | `carry-index-written` |
| C7 | marker phase `Written` | `carry-written` |
| C8 | marker phase `Attaching`, then the attach, then a verify | `carry-attaching`, `carry-attached` |
| C9 | the result: the checkout record (`done`, or `stop: Hold`), naming K and each carry done | `carry-result-recorded` |
| C10 | unmark | `carry-unmarked` |

C6 takes the VCS's own mark before it reads the index it classifies, so no VCS command can
change the next-commit record between that read and the write. The mark is held across the
classification, the private build, the flags and the refresh, the kind of window the VCS's
own index writes hold. A kill inside C6 leaves the mark, which reads `busy: VcsMark` and is
removed as the VCS's own killed index write requires.

### The write rule

For each planned path, against J, on a private index built from the files' snapshot with
every planned path set to its target and refreshed first (so a touched but unchanged file is
not an edit):

- a **file component** is *at target* when it is unmodified against its target (or the target
  is absent and no entry of that exact name exists), and *at input* the same against the
  snapshot; a component whose target equals its input is at input;
- a **next-commit component** is *at target* when its entries equal J's target and its
  skip-worktree flag equals the one the files' private index gives it, and *at input* when
  its entries equal the snapshot's; a stage-0 entry equal to the planned marker file counts
  as at input, so the planned stages are written;
- anything else is **changed**.

Per planned path:

1. every component at input or at target: write the components still at input (files in C5,
   the next-commit record in C6);
2. resolved by the operator (the plan's target was stages, the file is not at input, and the
   record holds one stage-0 entry equal to the file and not to the planned marker file):
   kept, done;
3. otherwise a **stopped-carry conflict** (`ConflictKind::ChangedAfterStop`): the file is left
   exactly as it stands, and the record takes stage 1 the version before the carry, stage 2 the
   carried version and stage 3 the file as it stands.

**K2** is taken inside C6, after C6 has taken the VCS's mark and read the record it classifies,
and before it writes: a backup of every next-commit entry C6 is about to replace and of every
rule-3 path's file as C6 hashed it, reported beside K (`Carried.finish_backup`). It is taken in
a first run as in a finish, whenever C6 writes a rule-3 path. With K2 taken after the locked
read, what C6 replaces is exactly what K2 holds, and nothing can change the record between the
two; the formal model checks this ([`formal-model.md`](./formal-model.md)).

## Finishing: `recover(Resolve)` on an interrupted carry

`recover` takes the hold, takes over the marker, and finishes by its phase:

- `Planned`, HEAD attached to B: nothing was written. Unmark; `NothingWritten`. The verb plans
  again, so edits made since are carried normally.
- `Planned`, HEAD detached at O, or `MovingOn`, HEAD detached at N: nothing of this carry was
  written. Publish the checkout record with `stop: SetBack` (branch B, keeping any carries
  done), unmark; `LeftStopped`. The verb continues with `bring(BranchTip { Carry })` on the
  set-back checkout, which carries onto B's tip as it is then.
- `Writing`: classify; write the file components at input, with in-the-way re-checked for each
  path that creates one (a failure makes that path a stopped-carry conflict, never an
  overwrite); verify; C6 by the rule; C7; C8. A file a kill left truncated or absent reads as
  changed and becomes a stopped-carry conflict, reported "changed after the carry stopped, or
  left part-written by the stop".
- `Written`, HEAD detached at O: classify; every component at target (or resolved by the
  operator): attach; otherwise a VCS command changed the checkout after the writes, so set the
  phase back to `Writing` and continue as above.
- `Written`, HEAD already attached to B at N (the operator attached it with the VCS after a
  kill): classify; every component at target or resolved: the carry is finished, record the
  result; otherwise `Moved`.
- `Attaching`, HEAD still detached: run the attach from where HEAD stands. `Attaching`, HEAD
  attached to B: read rwv's own attach entry (by message and value). Its value N: attached; record
  the result. Its value another commit, or B no longer resolves: detach at N and run the attach
  from there. No such entry readable, or the operator moved B or committed since: the carry is
  attached and finished; what the operator did since is theirs.
- HEAD anywhere else: `Refused { Moved }`. The exits are the walk-away, or `recover(Abandon)`
  under `--abandon-interrupted` (marker removed, the checkout as it stands, K listed).
- K, J or the snapshot unreadable: `NotInStore`; `Abandon` only.
- `failed` set (a file the platform would not replace, a refusing hook, a ref lock): the finish
  runs as for its phase, the same failure recurs until its cause is cleared, and the report names
  the paths and quotes the VCS's words.

A finish never merges and never snapshots the next-commit record. It writes only components at
their input (which K holds) and stopped-carry stage lines (whose versions are all in the
checkout, K, K2 or J). Its outcome is `Recovered::Finished` with the carries built from J, the
stopped-carry conflicts standing and the current unmerged entries; `kept_in_backup` is computed
then, never stored. A second kill during a finish lands in one of the same phases.

## Attaching, and moving on

From HEAD detached at O (after the writes) or at N (resuming a stop), read B:

- **B equals N and no other checkout holds B:** mark `Attaching`, attach, then read B, rwv's own
  attach entry and whether another checkout now holds B. B still N and unheld: attached; record
  `done`. Another checkout took B in between: detach at N and stop with `BranchElsewhere`. B
  vanished: detach at N and stop with `BranchGone`. B moved: detach at N and treat as moved again.
- **B moved again (to N2):** HEAD detached at N. With no unmerged entries standing, the call
  **moves on inside its own bracket**: it adds this carry's outcome to the checkout record's carries
  done, sets the phase to `MovingOn`, and starts the next carry onto N2. With unmerged entries it
  stops with `ConflictsBeforeMovingOn { to: N2 }`: resolve them and continue.
- **B gone:** HEAD detached at N; stop `BranchGone`, naming the action that creates the branch at N.
  N stays reachable through J.
- **B held by another checkout:** HEAD detached at N; stop `BranchElsewhere(dir)`, naming the action
  that takes B out of that checkout (or `PruneRegistrations` when that checkout's directory is
  gone). The attach never leaves two checkouts on one branch.

`resume` on a carry stopped with a hold is bracketed (phase `Attaching` or `MovingOn`): it re-reads
B and runs this from HEAD detached at N. A set-back is not resumed: it is the detached form of
`Behind`, and a bring takes it in one call. The attach's verify reads only rwv's own attach entry,
never the newest, so an operator's commit after the attach is never read as a race. With recording
turned off the verify reads HEAD's value, which equals B; the residual is the same race a plain
checkout has.

## Walking away

`rwv restore-point restore <repo> <K> --whole` is the walk-away from a carry in every state, and the only
one. Core makes one call, `restore_backup(seen, K, Whole)`, and the backend reads the checkout and
decides:

| State of the carry K belongs to | What it does first |
|---|---|
| interrupted (a marker names K) | takes the hold and the marker over (phase `PuttingBack`, operation `RestoreBackup`); the carry is not finished |
| stopped with a hold (the record names K) | publishes its own marker |
| set back, ended, or none | publishes its own marker; a standing set-back record is replaced at the end |

Then: keep what stands as a new backup (`KeptBeforeRestore`, reported); put back every file and
next-commit entry as K holds them, `--resolve` implied, removing every file and entry at a path K's
plan created and K lacks (by exact name, never one whose name folds to a path K holds); stand HEAD
detached at K's first parent O; publish the checkout record `stop: SetBack` naming B (from J; for a
backup with no plan, from the branch in its name; for one taken detached, no set-back record); release
the carry's own record if one stood; unmark. The marker stands from the first write to the last, so a
kill anywhere inside leaves `interrupted` with operation `RestoreBackup`, and `rwv restore-point restore` run
again finishes it.

After the walk-away the checkout is set back: detached at O with the edits it held before the carry.
`rwv doctor --fix --merge-edited-drift <checkout>` carries again, and `--set-aside-edited-drift` sets the held
edits aside onto B's tip: each is one call on the set-back checkout, whose bracket releases the set-back
record at its end, so a kill anywhere leaves either the set-back or that bring's own marker, never a
checkout that has forgotten B. After chained carries, walk away from the newest first.

A checkout record deleted by hand leaves a checkout detached at N (held stop) whose edits are exactly
the carried edits, or detached at O (set-back) with its pre-carry edits: an ordinary detached checkout,
nothing lost, K listed. A marker deleted by hand mid-write leaves part-written files that read as edits
against O, and the walk-away puts the checkout back exactly. Neither is traced from a log message.

## Guards on a carry's backups

`StoreOps::guard_backups` marks a backup `held` when a checkout's marker or record names it, directly or
as the plan of the backup it names (K, J, K2). `drop_backup` refuses a held backup, naming the step for
its state: interrupted, finish it or walk away from it in that checkout; stopped, clear the hold and
finish it, or walk away. A checkout that no longer exists holds nothing. `rwv restore-point prune` lists a held
backup and skips it. A carry's backup is the only home of a typed version when J names a version kept only
in it or a standing stopped-carry conflict in any checkout points at it; `drop` prints those versions and
needs `--dropping-kept-versions`, and `prune` never drops one.

## What core is told

Core hears `Carried` (per carry: branch, from, stands on, conflicts each with a `ConflictKind`,
`kept_in_backup`, K, K2), a `Hold`, `StepFailed`, `Progress`, `BusyBy` and the refusals above, and nothing
in a VCS's words. For `rwv doctor --fix --merge-edited-drift <checkout>` on one checkout: `busy` reports the holder
and writes nothing; `interrupted` with operation `Carry` is `recover(Resolve)`; `stopped: Carry` with a
hold is `resume`; a checkout record `done` is printed and released; otherwise (`Behind`, or set back)
`plan_bring(BranchTip { Carry })` and `bring`. Every `Carried` is printed in order, then a `done` record is
released and a held stop's stays. A call's `Carried` list begins with the carries done that the checkout
record already held, so every carry's report is printed exactly once, by the verb that ends the chain, and
none is lost to a kill between carries.

The report names, per carry, the backup that holds the state before it and the commands to see it and to put
it all back; conflicts by kind with the resolution line (`Nested`, `DeletedByYou`, `DeletedByIncoming`,
`NextCommitOnly`, `ChangedAfterStop`, `Other`, `Content`, `AddedBoth`); each version kept only in a backup,
computed at report time from J's plan and the stopped-carry conflicts standing, with the command that shows it
and the command that brings it back; the holds; `failed` with the VCS's own words quoted; `busy` with the
holder or the in-use mark. A cleanly merged edit is never listed.

## Kill and recovery

Finishing is `rwv doctor --fix --merge-edited-drift <checkout>`. Every other writing verb that meets the carry refuses,
naming finish and walk-away; `rwv abort` in that workspace restores its own operation's targets and gives the
carry's checkout the line "interrupted (a carry): finish it or walk away from it".

| Kill after | What stands | Finish | Walk away |
|---|---|---|---|
| reading | as before; private files; unreferenced objects | a fresh run | |
| C1 | K, no marker | a fresh run; the same edits over the same move plan the same J, and a carry backup of that plan and whole state is reused | |
| C2 | marker `Planned`, HEAD on B | `NothingWritten`, then a fresh run (edits made since included) | leaves set-back |
| C3 | marker `Planned`, HEAD detached at O | set-back stop recorded; the same verb carries from it | as above |
| C4 | marker `Writing { 0, n }` | every component at input: all written | `--whole` |
| inside C5 | some files at target; one maybe truncated | at-input files written; a truncated one becomes a stopped-carry conflict | `--whole` |
| inside C6 | the VCS's mark left | once removed | once removed |
| inside a ref write (C1, C3, C8) | the ref lock left | once removed | once removed |
| C6 | record, flags and stat data at target | C7, then attach | `--whole` |
| C7 | phase `Written`, HEAD at O | attach | `--whole` |
| C7, then the operator attached HEAD to B | phase `Written`, HEAD on B at N | every component at target: record `done`; else `Moved` | `--whole` |
| C8, before or after the attach | phase `Attaching` | the attach from where HEAD stands, its own entry verified | `--whole` |
| C8 (moving on) | marker `MovingOn`, detached at N | set-back stop recorded; the same verb carries from it onto N2 | `--whole` of the newest first |
| C9 | record and marker both | unmark; the report from the record | |
| C10, before core printed | record `done` | printed and released | an ordinary restore |
| inside `recover` or the walk-away | the same marker, unheld | the same call again | the same call again |

After a kill while `Planned`, anything the operator does is carried by the fresh run. After a kill while
`Writing` or later, an edit or deletion of a planned file, or a staging of a planned path, makes that path a
stopped-carry conflict; staging an unplanned path, or a new file, is left alone. B moved again before the
finish: a planned finish carries onto the new tip; a writing finish completes onto J's N, then moves on. Two
finishes at once: the second meets the hold (`busy`). rwv killed while a VCS child runs: the child holds the
hold until it exits, so nothing reads `interrupted` while it writes.

## What the carry does not protect

**B while the checkout stands detached** (from the set-back through the attach, and any held or set-back
stop): git lets another checkout check B out, or delete it, while C is detached, though it refuses both for a
branch under a rebase in another worktree. rwv's own store writes refuse (`Registered.holds` names B), and the
holds name the way back. Keeping HEAD attached during writes would close it and would make partial writes read
as edits.
