# The formal model of the bracketed writes

> **Implementation, not interface.** Nothing in this document is a stable
> surface: the structures described here may change without notice, and
> operating on them directly — with shell tools, file edits, or git commands
> against rwv-managed state — is not supported. Operations on or between
> workweaves go through rwv verbs. If you need an operation no verb provides,
> that is a UX gap: file it rather than working around it at the file level.

**Audience:** someone writing or changing the step table of an operation that
writes a checkout in more than one VCS write, its pause points, its kill
recovery or its walk-away; and someone running the release tier.

## What it is

`model/` is the package `rwv-model` (`publish = false`): a bounded,
exhaustive, breadth-first explorer of what a checkout can hold while rwv
writes it, when rwv is killed between or inside any two writes, when the
operator edits, stages, resets or commits at any moment (before, during and
after the call), when another checkout moves or takes the branch, and when
the operator then follows the advice rwv gives. Contents are symbolic: a
version the operator typed is a token the model follows into the checkout,
the next-commit record, the backups and the plans, so "is any typed version
lost" is a set question on every reachable state.

It is plain Rust with no dependencies. A library checker was tried and
dropped: its liveness check was unsound on cycles, and the recovery questions
here are about cycles (a recover that re-reaches a state it started from). A
separate specification language would link to the code only by name. A Rust
model links by type.

## What it checks

Each module models one family of operations, and each run reports, per kind,
how many reached states violate:

| Kind | Meaning |
|---|---|
| `LOSS` | a version the operator typed stands in neither the checkout nor any backup, plan or commit rwv keeps; or (two seats) a seat's write made a commit unreachable |
| `PLANNED-UNTRUTHFUL` | a carry's marker says `Planned` (nothing written) while a write the carry or its walk-away made still stands, so a recover would treat rwv's writes as the operator's edits |
| `RACE` | a call writes a checkout while the git process a killed rwv started there still runs |
| `WRONG-WRITE` | a recover moved a branch or HEAD it did not move; or (two seats) a seat wrote on a state it had seen change |
| `STALE-MARKER` | an operation's own marker stands once its record is gone, so neither its `--continue` nor its abort can finish it, only `rwv doctor --fix` |
| `STALE-RECORD` | (integrate, linked) the operation has ended, cleanly or by abort, and a record keyed to it stands in a checkout: an integration's, or one its own bring or linked write there left |
| `DUPLICATE-BACKUP` | a set-aside rerun after a kill before its marker took a second backup of a state a backup of the same operation already holds: a rerun over the same state finds and reuses it, and one over a changed state takes a new one, which then holds what it takes out |
| `RECORD-UNTRUTHFUL` | an integration's record says `complete` with a rewrite map that names a pick's image wrongly, or core relocked a repo whose record does not account for its tip (stopped, interrupted, or `complete: false` without `--take-as-finished`) |
| `VIEW-DRIFT` | (threaded) with nothing moved by anyone else since the verb's last wait, the store or checkout view the verb holds differs from what stands: a write's effect or view-after went unapplied |
| `SPURIOUS-REFUSAL` | (threaded) a write refused with nothing moved by anyone else since the verb's last wait: the verb planned from a view read before the wait, or from one its own writes left stale |
| `RECOVERY-FAILS` | from a state no rwv call holds, following the advice (finish, walk away, abandon after `Moved`, remove the VCS's own mark, recreate or free the branch, resolve conflicts) does not reach a checkout with no marker, record or mark: it loses a version, cycles, or finds no advised step |
| `LIVENESS` | (claim) a takeover tried again after a removal that left the claim's name standing, spending none of its retry budget and with nothing else changed since: the loop spins |
| `VERB-FAILED` | (housekeep) a verb's housekeeping that could not write its record failed the verb, where it must leave the checkout as it was and let the verb go on |

`PARITY-GUARD-WINDOW` is counted and does not fail a run: a seat's VCS write
acting on a state that changed after its last compare, which two git
commands racing in one checkout also do. `PARITY-WRITE-WINDOW` (carry) is
counted the same way: an edit landing between `read-tree`'s compare of every
file it will write and its write of that file is overwritten, as by any git
checkout. `PARITY-OWN-WRITE` is counted the
same way: the operator's edit of a file core wrote in a checkout, made before
core commits it, is committed with it, as `git commit <path>` after another
process wrote the path also does.

A violation prints the shortest trace from an initial state, and for
`RECOVERY-FAILS` the advised recovery that failed.

## Modules

- `content.rs`: the symbolic contents, the three-way merge over them, and
  the operator's starting edits (seven per path, from untouched to a staged
  version that conflicts beside a working one that does not).
- `tables.rs`: every bracketed operation's step table, each step with the
  test pause point that follows it, and which operations an explorer
  drives (`Operation::explored`).
- `carry.rs`: the carry (`bring(BranchTip { Carry })`) on two paths: C0 to
  C10 with the write rule, the backup K and the finish backup K2 taken inside
  C6 after its locked read, the marker's phases, `recover(Resolve)` by phase,
  the attach and its verify, moving on to a branch that moved again inside
  the same call, the checkout record and its stops, the walk-away
  `restore_backup(Whole)` under one marker with its keep-first backup and its
  per-path compares, `--abandon-interrupted`, plain `rwv doctor --fix`, and
  the git process a kill of rwv alone leaves writing files. With `--unanchors`, the operator deletes the backup ref of a backup a
  marker or record names (a carry's K and K2, an interrupted restore's
  backup and its keep-first) while no verb runs, leaving it readable and
  kept from a gc by nothing; every marker and record names its backups'
  commits beside their names, so every verb that meets one re-creates the
  ref before anything else, and one that ends with a backup still
  unanchored is `WRONG-WRITE` (`--mut-recover-skips-reanchor`;
  `--mut-restore-names-k-only`, a restore marker naming its backups by name
  alone). The bracket explorer does the same for a set-aside's backup
  (`bracket set-aside --unanchors`).
  A carry stopped on a hold (its branch moved again with conflicts
  standing, gone, or checked out elsewhere, by another seat with `--seat`
  and `--concurrent`) is resumed by the carry's own verb run again; one
  that refuses it (`--mut-held-stop-refused`) leaves the advised recovery
  cycling, `RECOVERY-FAILS`.
  With `--resets`, the operator moves HEAD with git while a stop waits,
  so the checkout's record names a stop the checkout no longer stands at
  (ended outside); `rwv doctor --fix` releases that record, and a fix that
  leaves it is `RECOVERY-FAILS` (`--mut-fix-leaves-ended-outside`). The
  code releases the record only from the checkout's own workspace; a fix
  run elsewhere names it and writes nothing. The model also runs that
  second place releasing it (`--mut-fix-from-elsewhere-releases`), at any
  step, a verb running in the checkout's own workspace or not, and the
  release lines run it clean, with the operator also free to check out the
  stop's commit again so the stop stands once more: the release is the same
  one write wherever it runs, judged on the same reading. The place is fix authority, which workspace's
  `--fix` may write a checkout's state, not what keeps the release safe.
- `bracket.rs`: `BringUp`, `Advance`, `Rewritten` (whose step has `Advance`'s shape: one VCS process moving the branch and the files by compare-and-swap), `Switch`, `Detach`, `SetAside` and
  `Commit`, each with its steps, the per-path finish
  rule (at the start write the target, at the target done, otherwise leave it
  and keep it in the finish's backup), the checking two-way move refusing
  only a path at neither end (one whose file and next-commit entry already
  hold the target is nothing to write), the compare-and-swap of what the
  operation moves, the git process that outlives a kill of rwv, `Moved` and
  `Abandon`.
- `linked.rs`: creates and removes of linked checkouts made as steps of
  an operation (alignment's creates inside the record, a prune's removals,
  a retire's removals before it deletes the workweave), each journaled
  before it runs with a marker carrying the operation's key, killed between
  its steps, inside its file write (a create's files part written, a
  removal's part deleted), or as rwv alone with its git running on.
  `--continue` finishes the operation's own interrupted writes; `rwv abort`
  finishes them too, keeping first what was written there since, then puts
  back every checkout it wrote at its pre-op state: one it made is removed,
  one it removed (in full or part, or written to since) is kept and made
  again, as `git rebase --abort` resets what was done at its stop. Abort undoes only where the operation marked a
  write, not every write it journaled. A write another call left refuses
  `Interrupted` until its owner finishes it: `rwv doctor --fix` finishes a
  keyless one only, and one an operation's key names is that operation's
  `--continue` or abort's to finish; a live git refuses `Busy`. A retire keeps the workweave when
  a removal fails. A create with `--placement placed` registers without
  files, places what other checkouts of the store hold, writes the missing
  files, compares each placed file to the record and, keeping first what
  differs, checks out again each one that differs, all inside its marker; `placed-mismatch` has the placer
  take a file whose bytes are not the record's. Killed between placed paths
  or between the compare and the repair, the create's recovery writes the
  missing files and keeps first, then checks out again, every file that
  differs from the record, an operator's edit made after the kill
  included. A create that ends holding a placed file not the record's is
  `WRONG-WRITE` (mutants `--mut-placed-unverified`,
  `--mut-finish-unrepaired`); a recovery that checks out again without
  keeping first is `LOSS` (`--mut-repair-unkept`). One file per checkout. Every write the operation makes, in the
  workspace it owns or one it holds by lease, carries its key
  (`--mut-lease-unkeyed`, a write in the leased workspace left unkeyed,
  is `STALE-MARKER`: its own abort cannot take it up).
- `adopt.rs`: `rwv adopt`, a project of another weave moved with its
  member clones into this weave under one record (owner at the destination,
  leases at the source and at each workweave): the source's surfacing taken
  down, each member and then the project moved, each moved store's
  checkouts relinked, each workweave's marker re-pointed, the destination
  surfaced. A move is a rename, or across filesystems (`--cross-fs`) a copy
  into a staging directory, verified and renamed into place, then the source
  removed. rwv is killed between any two steps and inside a copy; the
  operator edits a clone wherever one stands while no verb runs, and merges
  by hand two copies a kill left standing that differ, which the move
  refuses naming both. `--continue` goes on; `rwv abort` takes the
  destination's surfacing down, re-points the markers, moves every clone back
  and relinks and surfaces at the source. Any edit gone is `LOSS`; once no
  record stands, a clone on both sides, a copy a kill cut short standing as
  the clone, or a link, marker or surfacing naming the side the project is
  not on is `WRONG-WRITE`. Mutants: a move that removes its source over two
  differing copies without comparing (`--mut-both-unchecked`), a leftover
  staging directory taken as the copy (`--mut-staging-trusted`), an abort
  that leaves the markers at the destination (`--mut-abort-skips-repoint`),
  and a copy that removes its source before the rename
  (`--mut-remove-before-rename`).
- `member_move.rs`: `rwv member move`, members changing projects as one
  operation over two project repos under its record and a savepoint of
  each: the destination's add, then the source's remove, each written to
  disk and committed under the operation's key, whose record is how abort
  knows the commit as the operation's. rwv is killed between any two steps; `--continue` judges what
  is done from each repo's committed manifest, and `rwv abort` moves each
  branch the operation committed on back to its savepoint. The operation
  ends with both sides moved or both back (`WRONG-WRITE` otherwise), and
  both ways out finish from every kill (`RECOVERY-FAILS` otherwise).
  Mutants: a side's commit known to abort only through a tip journaled
  after it, not its keyed record (`--mut-journal-after-commit`), and progress judged from the
  manifest on disk (`--mut-progress-from-disk`).
- `clear.rs`: a move of the project repo inside an operation (a sync's
  or a landing's bring or integrate) onto a tip that tracks, byte for byte,
  a generated file the checkout holds untracked: the clear journaled under
  the operation's record, the file's bytes judged again just before it is
  removed, then the move, which writes the file back as the destination
  holds it. rwv is killed between any two steps and the operator edits the
  file at any time; `--continue` judges again and moves, and `rwv abort`
  puts back the file the operation cleared. An edit gone is `LOSS`; abort
  ending with the file gone from the pre-op tip is `WRONG-WRITE`. Mutants:
  a clear that removes without judging the bytes again
  (`--mut-clear-unchecked`), and one not journaled
  (`--mut-clear-unrecorded`).
- `partial_abort.rs`: `rwv abort` over up to three targets one of which it
  cannot write: another process holds its checkout, or a write of the
  operation's own was cut short there. Abort restores every other target,
  leaves that one as it stands, keeps the record and savepoints and names
  the wait or `--abandon-interrupted`; run again once the hold is gone, it
  ends the operation. rwv is killed between any two steps, and another
  process takes and lets go of a hold on any target. An abort that ends
  leaving a target it could have restored, or drops the record with a
  target off its savepoint, is `WRONG-WRITE`; a write under another's hold is
  `RACE`. Mutants: a held checkout refusing the whole abort, the rule before
  (`--mut-busy-blocks-all`), and the record dropped after a partial abort
  (`--mut-drop-after-partial`).
- `claim.rs`: the landing claim on one target. A holder writes its op
  record, takes the claim by an exclusive create, and locks the claim file
  for as long as its process runs; it works, its record changing or
  stalling for as long as the scheduler likes, then releases the claim and
  drops its record. It is killed at any step or stops on a conflict, its
  record and claim left and its lock released. One or two waiters try the
  create and judge a standing claim: a claim whose op is recorded is never
  taken from it, and is waited on however long while its lock is held,
  otherwise while its record changes and up to the budget past the last
  change, then refused naming its exits; a claim whose op is recorded
  nowhere is taken over by a removal that compares the claim with the one
  read, unless a process holds its lock: the lock outweighs a missing record
  (`--record-loss` loses H's record while H runs locked), and the claim is
  waited on. With `--pins N` another handle holds the claim file open, and
  while it does a removal leaves the name standing (Windows'
  delete-pending, usually brief), the holder's own release included; a
  takeover whose removal left the name reading as the dead claim backs off
  and removes again while it still reads so, each try spending a retry
  budget of the removal's own (`CLAIM_WAIT` from its first try, the backoff
  doubling from 5ms to 250ms); a name left standing that cannot be read (a
  sharing violation, a partial or garbled file) is retried the same way,
  so the handle closing before the budget is spent lets the take go through, a name reading as something else ends
  the retries and the take tries again, and once the budget is spent it
  refuses `claim-left-standing`, naming the file. Two landings holding the
  target, or a claim taken from an op whose record stands or from a process
  holding its lock, is `WRONG-WRITE`; a takeover that tries again spending
  nothing, nothing else having changed, is `LIVENESS`; a
  `claim-left-standing` refusal with the budget unspent or with no handle
  holding the file is `SPURIOUS-REFUSAL`; refusing a holder whose process runs, or a
  claim no op is recorded for, is `SPURIOUS-REFUSAL`. `--no-locks` judges by
  the record alone, where refusing a stalled running holder is the
  fallback's cost. Mutants: the progress budget alone, the rule before the
  lock (`--mut-progress-budget`); a recorded op's claim taken over once its
  process is gone (`--mut-takeover-with-record`); a dead claim waited on
  (`--mut-dead-waited-on`); a takeover that removes without comparing
  (`--mut-blind-takeover`); a takeover retrying a removal that left the
  name at once, spending nothing (`--mut-unbounded-retry`, `LIVENESS`); one
  refusing at the first such removal (`--mut-refuse-first`); one whose
  retries go on reading the name as standing once the handle has closed
  (`--mut-retry-stale`); one refusing as soon as the name cannot be read
  (`--mut-refuse-unreadable`); and a missing record read as dead over a held lock
  (`--mut-record-over-lock`).
- `trash.rs`: `rwv member remove --delete`, with no operation record. It
  commits the manifest's removal, judges the clone again against the first
  judgment, renames it into a `.rwv-trash` slot beside it and deletes the
  slot. rwv is killed between any two steps; running the verb again deletes
  a standing slot unjudged and judges afresh what still stands at its path,
  and `rwv doctor --fix` deletes abandoned trash. The operator commits in
  the clone, and pushes, at any time before the verb's last read. A commit
  no remote has deleted is `LOSS`; a committed manifest naming a member
  whose clone is gone is `WRONG-WRITE`. Mutants: no second read before the
  rename (`--mut-no-recheck`), and the clone trashed before the manifest's
  removal is committed (`--mut-trash-before-commit`).
- `migrate.rs`: `rwv doctor --migrate`, with no operation record: every
  arm that finds state an earlier release wrote, run in the order of its
  `after` edges, one write a step, over three workspaces (the primary, a
  workweave and a workweave nested under it) and the weave they share (the
  old index file, the new index, the lock-driver config, a below-floor row).
  A current-schema operation holds its workspace's sites except the marker
  and index arms; an old-schema operation withholds only its starting-state
  refs. rwv is killed between any two steps; running the verb again, and
  each line it printed, finishes. The operator edits and stages the tracked
  file, continues or aborts a current operation, discards an old one, runs
  `branch set-mode`, the bridge release's line, or an adopt of a workweave
  root whose name neither index holds, between runs and, concurrent,
  during one. An operator's edit or staged version gone from the file and
  the next commit is `LOSS`; a write in a weave holding a below-floor row,
  by an arm other than the marker and index arms in a workspace a current
  operation holds, or while an arm it comes after has a remaining site, is
  `WRONG-WRITE`; a printed choice whose verb's needs do not hold is
  `SPURIOUS-REFUSAL`; a second restore point of one commit is
  `DUPLICATE-BACKUP`; and a state from which the verb, run again with each
  printed line and the adopt, does not reach an empty scan and every marker
  current is `RECOVERY-FAILS`. A run's starting states are chosen by
  `--vary` letters (marker, hold, file, ledger, record, history, refs,
  index, driver, floor); a letter not given pins that dimension to the
  value that needs migrating, so the release set covers the product as
  several lines. Mutants: `after` ignored (`--mut-list-order`, a choice
  printed before its needs are clear); the old index file removed before
  the new index is written (`--mut-old-file-first`); the floor read after
  earlier arms wrote (`--mut-floor-per-arm`); holds not read
  (`--mut-held-written`); holds withholding the marker
  (`--mut-resolution-withheld`); an old operation withholding the content
  arm (`--mut-old-op-withholds`); the working file overwritten with HEAD's
  transform (`--mut-working-from-head`); and a restore point made without
  looking for one holding the commit (`--mut-second-restore-point`).
- `workweave_delete.rs`: `rwv workweave delete`, and the same steps run by
  a landing retiring its seat (`--retiring-landing`). A run empties the
  trash an earlier one left, asks of all that would go, and writes nothing
  until every answer is in. What holds the workweave ends the run there: a
  delete refuses, a landing is over and leaves the workweave to the delete.
  Else it writes `.rwv-deleting` naming the feature and its target, removes
  the checkouts, the project's last, moves every entry but the marker and
  the journal into a trash slot (a retiring landing's op record with them,
  which ends that operation), takes the feature's branch where it was landed
  as asked and still is, then its branch record, removes the directory, and
  forgets the index entry. rwv is killed between any two steps. A rerun
  reads the feature from the journal once the project checkout is gone.
  `rwv land --continue` goes on with a workweave whose op record stands. A
  delete refuses it while that checkout stands and finishes it once it is
  gone, as `rwv doctor --fix` does where no op record stands either.
  While a checkout stands the operator commits on the feature, and the commit
  may land (`--edits`); between runs something comes to stand in the workweave
  that nobody gave a word for (`--puts`). What is saved there while a run
  removes it is not in the model. A feature branch deleted holding work the
  target lacks is `LOSS`; a workweave gone from the index and disk with its
  delete unfinished (a landed feature's branch kept and not named), or a
  journal left by a run that took nothing, is `WRONG-WRITE`; a rerun that
  cannot finish it is `RECOVERY-FAILS`. Mutants: the journal written after
  the checkouts are removed (`--mut-journal-late`) or before everything is
  asked (`--mut-journal-first`), the branch taken on the answer alone, not
  looked at again (`--mut-rule-unchecked`), and the index entry forgotten
  before the directory goes (`--mut-forget-first`).
- `hold.rs`: one checkout's hold and marker as other processes see them.
  A writer runs a bracketed write whose VCS step is a child it leads (the
  marker names the child's group before the handshake byte lets it run
  git), and is killed at any step, its child left running, the child
  maybe leaving a hook's job in its group. The child writes its output to
  files rather than to pipes rwv reads, so nothing it or a hook prints
  after the kill ends it. Readers (`rwv status`, `rwv
  doctor`) probe, and other writers (`recover`, `doctor --fix`, a landing)
  try to write, on a filesystem with locks or under the pid-and-host rule,
  the holder on this host or another. The writer also reads its own
  checkout under its own hold, and another of its threads forks a child that
  keeps a copy of the hold until it execs; a release unlocks the hold's
  open description before closing it, so that copy holds no lock. A
  reading of `interrupted` or of idle while a
  process may still write there, or of `busy` once none exists, is
  WRONG-READ (`--mut-busy-read-idle`, a verb judging a checkout without the
  busy test, reads idle under another's hold); a write while another may
  still write is RACE.
- `restore.rs`: `restore_backup` of a backup no carry names: a `Paths`
  restore of the working or the next-commit versions, with and without
  `merge` and `resolve`, and `Whole` of a backup taken on a branch or
  detached. Every starting pair of a backup's versions and what stands
  (staged, conflicted, not compared by the VCS, deleted), the keep-first
  backup, the per-component compare with it before each file and
  next-commit write (a component changed since is left), HEAD put back by
  compare-and-swap, the set-back record last, and the same restore run
  again as the recovery. `MARKERS-UNSEEN` is its own kind: a conflicted
  path's next-commit entry replaced by stage 0 without `--resolve`. With
  `--set-aside` the restore point is a set-aside: a `Paths` restore of every path
  that leaves nothing of its other version to take back journals
  in its marker that it renames it taken back, and does so after
  its writes (step `N`) only where it left no path. A rename while a
  version it holds is not in the checkout, the operator having
  changed nothing since the restore read it, is `WRONG-WRITE`; such a
  restore ending with the restore point still marked a set-aside is
  `RECORD-UNTRUTHFUL`. Mutants: the rename before the writes
  (`--mut-rename-first`), the rename despite a path left
  (`--mut-rename-despite-left`), and the decision held by the call and not
  journaled, which the rerun after a kill forgets (`--mut-rename-unjournaled`).
- `recovers.rs`: who finishes an interrupted bring or commit. A write keyed
  to an operation is finished only by that operation's own steps; a keyless
  one by a verb outside any operation that makes writes of its row
  (bring-ups by every such verb, advances, switches and detaches by the
  moving verbs, commits by `rwv lock --commit`). Every interrupted write a
  checkout can hold, met by every caller (an operation's step, its abort,
  the `--continue` of another verb than the one whose record stands, a verb
  outside any operation), with operations' records discarded and the
  write's checkout moved by the operator between calls. A verb outside
  any operation also writes while another operation's record stands in its
  workspace; its write is keyless, since an operation's key travels only
  with that operation's own views (`Views::enter_operation`), and keying it
  to the standing record is the `--mut-adopts-standing-key` mutant. A write whose
  checkout moved refuses `Moved` to its own operation, which ends it by
  abort's interrupted line or `--continue --abandon-interrupted`, keeping
  first. No call finishes a write of another operation
  still standing, of none from inside one, or of another row
  (`WRONG-WRITE`), and every interrupted write whose operation stands or
  that had none has a verb that finishes it with no flag
  (`RECOVERY-FAILS`). Bounds: two operations, the write keyed to one or to
  none, up to four calls; the release run exhausts them in under a
  millisecond. `recovers_keyless` in `src/vcs.rs` is held to it by
  `model_link_test`.
- `integrate.rs`: `Replay`, `Merge` and `Copy` (`integrate`), `Resume`
  and abort's `Restore`, inside one core operation over one or two repos:
  the journal, the savepoints (filed again by a continue, a repo's first
  filing standing, so a kill before they are all filed leaves none
  unfiled when an integration starts; an integration in a repo with no
  savepoint, or abort moving one back without it, is a wrong write), each
  repo's integrate under its bracket,
  `resume` of a stop, `recover` of an interrupted call, the relock (its
  intent journaled, then core's write of `rwv.lock` in the project checkout,
  then its commit under the operation's key, writing nothing where the
  project's tip already holds that lock, so a continue after a kill commits
  it once and abort puts back both an uncommitted write and the operation's
  own commit), the continue's re-map of the project's branch (a rewrite of
  the replay's recorded tip carrying the relock, as a bring keyed to the
  integration, whose recover finishes it and keeps the integration's record;
  nothing moves where the operator committed on the recorded tip), the
  operation's own interrupted writes finished when it is taken up again,
  before its first step, alignment and the release, and abort's lines
  (untouched, move back keeping the tip left,
  cancel keeping a whole-state backup first, foreign left). The VCS
  process is modeled step by step (apply, commit, the replay's `--exec`
  line moved to git's done list, its append, a merge's or copy's quit of
the stop state after its last commit), so a kill falls between or
  inside its steps: rwv and its group, rwv alone with git running on, inside
  a pick's write (a partial result), while git holds `index.lock`, or git
  between a replay's branch move and the removal of its state. git is also
  killed alone while rwv lives and waits on it, between its steps or inside
  a pick's write: where the platform reports no signal (a killed `git.exe`
  exits with a code), the exit alone cannot tell this from a stop, so the
  call reads the end from the state git leaves. The stop marks are an
  unmerged index; a resolution staged at a stop, the operator's or a
  recorded resolution's (`--rerere`: a merge's or copy's conflict resolved
  by rerere stops with nothing unmerged, `MERGE_MSG` listing its
  conflicts); and a line of the operator's last in a replay's done list
  (`--breaks MASK`, after each pick the mask names): a `break`, an
  `edit`, or an `exec` of the operator's that failed or whose run a kill
  cut short. These are one transition in the model: git stops after a
  pick it committed whole, with nothing unmerged, and a continue goes on to
  the next line without running that one again. An `exec` of rwv's own
  (the replay's pair append) is not a stop mark; a kill of git inside it
  is the cut-short kill above. A
  standing operation with none is cut short. Reading that exit as a stop
  (`--mut-kill-read-as-stop`) records an ordinary stop that a continue then
  commits, partial write and all, for a replay, a merge and a copy alike:
  `WRONG-WRITE`. The rule leans the other way where the state is unclear,
  and the model checks that the lean is safe: reading a real stop with
  nothing unmerged as cut short (`--mut-mark-read-as-cut-short`, only an
  unmerged index counting) runs clean on the rerere and break lines. A
  stop read as cut short ends the verb naming what to check; the stop
  holds no partial write, so the continue that follows resumes it as it
  would a stop. The
  operator resolves conflicts, retypes a resolution while rwv runs
  (`--concurrent`), and with the `--hand` budget continues, cancels or
  skips by hand, adds a commit to the replay's plan (a result holding a
  commit no pick made reads `complete: false`; `--mut-fold-added-as-complete`,
  which reads it as added, is RECORD-UNTRUTHFUL) or deletes its record
  file, or a foreign tool ends a stop and commits on its HEAD, which the
  continue must not conclude over (the relock pinning a commit the
  operation did not write is untruthful); with `--moves` moves a branch to
  a tip of their own. `--carry` makes the replay a carry: the member's own
  commits replayed from a base above a commit it took in that the
  receiving tip dropped. The carry is the same replay; what it adds is that
  an integrate a continue issues again replays from the base the plan
  journaled, so a result holding the commit below the base is
  `WRONG-WRITE` (`--mut-carry-base-unjournaled`, a continue that reads the
  lineage base again). The advised
  recovery is checked twice from every state no rwv call holds: following
  `--continue` (with `--take-as-finished` and `--abandon-interrupted` where
  a refusal names them) and following `rwv abort`.
- `checkouts.rs`: `CreateCheckout` and `RemoveCheckout`, bracketed in the
  store's shared state. Create registers, then populates each path; remove
  keeps first every edit and every commit only the checkout's HEAD reaches,
  marks, deletes each path, then the registration. The operator edits paths
  and commits on the checkout's detached HEAD before, during and after the
  call; removing the registration ends that HEAD, so its commits count only
  while the registration stands. `recover(Resolve)` refuses `Moved` when HEAD
  moved after the kill, and otherwise finishes with the per-path finish rule:
  a path unlike the record is kept in the finish's backup and then
  written, an operator's write after the kill included. With
  `--placement placed`, create registers without files, places each path
  from another checkout of the store, writes the paths still missing, then
  compares each path to the record and, where one differs, keeps the
  checkout's state in one backup and writes again each one that differs;
  under `placed-mismatch` the placer puts another version at a path. A kill
  between placed paths, or between that compare and the write, is finished
  by the same rule. A create that unmarks with a placed path unlike the
  record is `WRONG-WRITE` (`--mut-placed-unverified`); a live verify that
  writes again with nothing kept first is `LOSS` (`--mut-verify-unkept`),
  in both explorers.
- `update.rs`: `rwv update --remote` over up to three repos: each branch
  the remote moved past reset as a ref, then pinned, under the operation's
  record, with rwv killed between any two steps, then `--continue` or
  `rwv abort`. The continue goes on from the plan the record journaled for
  each repo, not from divergence read again, so a branch reset before the
  kill is still pinned. The first repo is the project, whose pin is the
  relock commit the operation journals and makes on its branch; a continue
  meeting that commit does not reset over it (`--mut-reset-over-relock`, a
  reset that keeps the operation's own commit as foreign, is `WRONG-WRITE`).
- `birth.rs`: a member's birth in `rwv update`, with no operation record:
  the member cloned with no branch and no file, a keyless switch making its
  branch at the lock's pin (or, `--unpinned`, at the remote's tip) inside
  the switch's marker, the branch set to take in from its declared branch,
  then the same run aligning the member from the store view it holds. rwv
  is killed between any two steps; running `rwv update` again finishes a
  switch a kill cut short from its marker and aligns a clone with no branch
  at the pin. A run that ends with the member off its pin, on no branch, or
  taking in from nothing is `WRONG-WRITE`. Mutants: a switch whose effect
  leaves out the branch it made, so alignment makes it again
  (`--mut-create-twice`, `VIEW-DRIFT`); a rerun taking a clone with no
  branch as aligned (`--mut-unborn-unaligned`); and a clone that makes the
  remote's default branch at its tip for the switch to move back, which a
  kill after the clone leaves off its pin (`--mut-clone-makes-branch`).
- `seats.rs`: two seats landing into one checkout beside the operator's own
  git commands, each under the checkout's hold with a re-read and compare
  before the VCS write.
- `one_run.rs`: a seat that takes another branch in for one run (`rwv sync
  --target`), over one repo of linear history: the take's record of the
  taken tip, the taken branch's landing (a fast-forward, or a rebase that
  resolves conflicts, so its result is no patch-equivalent of the seat's
  copy) and the stamp it leaves, a landing killed once it landed and
  aborted, a landing rwv did not see (squashed or rebase-merged on a host,
  or made on another machine), which stamps nothing, the taken branch retired
  or abandoned, the target's moves, the seat's own work, and the seat's syncs,
  plain or of the taken branch again, which take the recorded tip as base
  where the branch taken in holds a stamped tip and refuse while it does not.
  The seat also lands into the other branch for one run (`rwv land
  --target`), or is killed once it did and aborted: each landing is recorded
  beside the take with what every replay of it made, and is a base where the
  branch taken in holds one of those, else work the sync replays as the
  seat's own. The other branch syncs too, or is put back on the target with
  what it held given up, and the pins its landing brings into the target's
  history bound the seat's work unless the record shows it the seat's own.
  The seat's sync is also told what became of the taken branch, true or
  false: `--taken-own` lets the take go and replays its commits, and
  `--taken-landed` carries the seat's own work from the taken tip and keeps
  the tip it leaves. It checks `LOSS` (gone from the seat: its own work, what
  it was told is its own, or the taken branch's work, unless the target or a
  kept tip holds it, or the taken branch gave it up), `WRONG-WRITE` (one
  piece of work held twice: an old copy replayed onto what landed, but for
  work the seat was told is its own, and work it landed into a branch that
  then landed unseen) and `RECORD-UNTRUTHFUL` (the took-in record naming a
  commit the target never was). Its mutants: the take recorded nowhere, the take written as the
  took-in record, a stamp counted whether or not the branch still holds it, a
  carry whether or not the taken branch landed, a stated landing that keeps
  nothing, a stated ownership that carries past the commits, a one-run landing
  recorded nowhere, or recorded across its abort, the seat's or the other
  branch's replay of it not recorded, a pin that bounds work the record shows
  the seat's own, a stated ownership forgotten once its sync ends, and a taken
  tip that is a base though it holds own work given up.
- `threaded.rs`: one verb's run of writes in one store (advance a checkout's
  branch, move a branch no checkout holds, write a file in the checkout and
  commit it, advance again), planned from one store view and one checkout
  view read after its last wait, each write compared inside the call and its
  effect and view-after applied to what the verb holds; the file write takes
  the checkout's view until the commit hands one back. The operator commits,
  edits, detaches and moves the other branch during the wait and between
  steps. The first advance's VCS step may fail after it moved the branch
  and before it wrote the checkout's files, reporting what it wrote: the
  verb applies that to its views and goes on. The store view also holds the
  integration record as the verb read it; the verb's write of a record
  naming the moved branch's tip takes the held one away, so the next read
  is of what the store holds. `--no-compare`, `--no-apply`, `--no-reread`,
  `--mut-failed-unapplied` and `--mut-record-unforgotten` (a record write
  that leaves the held record in place, `VIEW-DRIFT`) are its mutants.
- `explore.rs`: the explorer. States are kept as 64-bit fingerprints: two
  states that hash alike merge, so a run can miss a state but never reports
  one that does not exist (at 10^8 states the chance of any merge is about
  3 in 10^4). It applies the reductions an explorer declares (below), keeps
  the visited set in one flat open-addressed table (8 bytes a slot, 12 with
  budgets), and offers explorers `RecoveryCache`, a memo of advised-recovery
  lengths in fixed memory (2^22 slots, 40 MB) that can forget a length and
  never returns a wrong one, and `Renaming`, which numbers typed-version
  tokens by first appearance.

## Reductions

An explorer may declare two reductions on its `Model`; both default to none.

- `canonical(&mut S)` rewrites a state to the representative of its class.
  The engine stores, checks and expands only representatives, and replays a
  trace through them. Sound where a state and its representative are judged
  alike (the same violation kinds, the same advised-recovery verdict) and
  their successors' representatives pair off: a bisimulation, so every kind
  reachable from one is reachable from the other.
- `budget(&S) -> [u8; 8]` and `set_budget` name the counts of actions a
  state may still take: kills, typed edits, other-checkout moves, hand
  commands. The visited set is keyed without them, and a state arriving
  with a budget that an earlier arrival of the same key covers (at least as
  much of every count) is not expanded again; one that is not covered is
  expanded again, unchecked, since its verdict is the earlier one's. Sound
  where a count never grows, every transition a count enables is also
  enabled with a larger one and keeps its surplus, nothing but that gating
  (and `pruned`, cutting a transition that overspends) reads the counts, and
  the verdicts do not depend on them: then every path from the smaller
  budget is a path from the larger, and every kind it reaches is reached.

The reductions in use:

| Explorer | `budget` | `canonical` |
|---|---|---|
| `seats` | operator moves left | the two seats swapped into fingerprint order, the hold's index with them: the seats run one program |
| `threaded` | operator moves left | none |
| `integrate` | kills, hand commands, moves | typed-version tokens renamed by first appearance; `kept` trimmed to tokens still owed (it is read only to decide whether an owed token is lost) |
| `carry`, `bracket`, `restore` | kills, edits, moves, resets, carries, walk-aways as the explorer has them | the same token renaming and trimming over every content the state holds |
| `checkouts` | kills, edits, commits | typed-version tokens renamed by first appearance in the directory's files, the compare's, the keep-first's and the marker's; a token no file holds is named by which of the commits only HEAD reaches, the backups of files, the backups of those commits and what is owed hold it. Backups of files and of commits are two sets, so renaming the one renames the other alike |

Token renaming is sound because tokens are compared only for equality and
membership: renaming is a bijection over the whole state, so every merge,
compare and loss check reads the same. It also removes any bound that reads
a token's number (such a bound breaks the contract); the renamed space stays
finite, since a token no content names is gone. Symmetry of repos, picks or
paths is not declared: `integrate` and the carry walk them in index order,
so permuting them is not a bisimulation. Partial-order reduction is not
used: every reached state is checked, so every operator action is visible.

### Checking a reduction

`--unreduced` turns the declared reductions off, and
`rwv-model <config> --check-reduction` (`--contracts` runs its first half
alone) first walks the unreduced space and
holds every state to both contracts: the state and its representative are
judged alike, have the same budget and reach the same representatives; with
one less of any count the state is judged alike and reaches nothing it does
not reach with at least as much. Then it explores the configuration to
exhaustion with the reductions and without (`--unreduced`) and holds that
both find the same violation kinds and keys. The first part is the strong
one: a seats symmetry that forgot to remap the hold kept the same kinds and
keys and broke the successor contract. Run it on every mutant of an
explorer whose reductions change; the release set holds one line per
explorer.

## The link to the code

`tests/source/model_link_test.rs` runs in every gate. Once the code passes any
pause point an operation's table names, it must pass exactly the points that
table names, read from the literals handed to `test_pause::point` under
`src/`. A step added, renamed or dropped on either side reddens there. Points
the tables name that unrelated code already passes are listed in that test
with the operation they collide with, so the collision is resolved in the
open when that operation's code lands; the test also holds that each
explorer's program counters run exactly the steps of its tables.

Each explorer maps its program counter to its table's step by an exhaustive
`match` with no wildcard arm, so a step added to the model has to be named.
The code's own types are bound to the model's the same way: a test module
beside the code's type (`model_link` in `src/git/carry_plan.rs`, for the
carry's write-rule standings and rules; `model_link` in `src/git/carry_plan/write.rs`,
for the carry's phases and stops; `model_link` in `src/vcs/view.rs`, for the
operations whose markers stand and the holds a stop waits in) matches each code variant to a model
variant with no wildcard arm, and each model variant back, so a variant
added on either side fails to compile until it is mapped. The module sits
beside the type because the code's types are private to the crate, and a
unit test sees them where `tests/` does not.

## Running it

Only inside a memory-capped scope with no swap. The space grows by orders of
magnitude per bound, `--max-states` is the only bound inside the process, and
an uncapped run of the first version of this model took a host down:

```sh
cargo build --release --manifest-path model/Cargo.toml --examples
systemd-run --user --scope -q -p MemoryMax=8G -p MemorySwapMax=0 \
  timeout --kill-after=30 900 target/release/examples/rwv-model carry --edits 1 --max-states 10000000
```

(In a weave it is under the weave root's `target/`.) The command line is an
example rather than a binary target so that the repository holds one package
with binaries, which `cargo install --git` of it needs.

`rwv-model --help` lists the models and their bounds (the integrate explorer's are its own: repos, picks, conflict masks, kills, hand commands, moves): typed edits
(`--edits`), other-checkout moves (`--seat`), resets and HEAD moves
(`--resets`), carries (`--carries`), walk-aways (`--walkaways`), kills
(`--kills`), whether the operator acts while rwv runs (`--concurrent`), and
the starting edits of each path (`--init0`, `--init1`, indices into
`content::initial_edits`; `--each-init` explores every pair on its own and
sums the outcomes, which costs the same time as one run over all of them and
a fraction of the memory, since their spaces barely overlap; `--jobs N`
explores N pairs at once, each in its own thread, and prints them in order). `--expect KIND`
turns a run into a check that
the kind is found, and stops at the first. `--sample N` prints every N-th
state reached, which is how to find which part of a space is large.

`rwv-model release` runs the release set and `rwv-model smoke` a set of a few
seconds. The release set holds every explored operation at bounds that
exhaust inside the cap, and one mutant per property: a copy of the model
with one decision reverted (K2 decided before C6's read; no process-group
rule; the walk-away marking `Planned` first; a finish that overwrites; the
walk-away writing next-commit entries without comparing them with its
keep-first backup; a recover that ignores `Moved`; a seat with no compare;
a call finishing a write whatever key it holds; an operation finishing a
keyless write; a verb finishing a keyless write of another row; the moving
verbs, or `rwv lock --commit`, leaving one of their own row;
`recover` continuing a VCS operation cut short; a verb continuing a
cut-short stop in the run that found it; a killed VCS process's exit read
as a stop; abort moving back without keeping
the tip left, canceling without its whole-state backup, or moving a tip it
did not write; a fold that reads a missing pick pair as dropped; a relock
of a result the record does not account for; a relock that commits again
where the tip already holds its lock; a relock written and committed before
its intent is journaled;
a checkout's recover that repopulates or deletes over what the operator
wrote after the kill; a removal that keeps nothing first; a migration whose
index arm removes the old file before it writes the new one, whose floor is
read after earlier arms wrote, whose holds are not read or withhold the
marker, whose old-operation hold withholds the content arm, whose working
file is overwritten with HEAD's transform, or that takes a second restore
point of one commit).
Each mutant must be caught; a mutant the set stops catching means the model
stopped checking that property.

`scripts/ci-local.sh --stages=model-check` (and `--tier=release`) builds the
package and runs its tests, then runs each line `rwv-model lines release`
prints in its own capped scope under `MODEL_CHECK_TIMEOUT_SECS`,
`MODEL_CHECK_JOBS` lines at a time (default 4), each capped at 8 GB unless
the line declares its own cap with `--memory-max`, and fails naming each line
that did not meet its expectation; it refuses where `systemd-run` is not on
`PATH`. The lines are independent and listed heaviest first, so the stage takes
the time of its longest lines rather than their sum; each scope still caps one checker, so
the jobs bound the host memory the stage can take at 8 GB each.

## Using it for a new step table

Write the operation's table in `tables.rs` first, then its steps in the
explorer that owns its family (`bracket.rs` for a non-carry checkout write),
mapping each program counter to its table step, and add its configuration and
a mutant of its central decision to the release set. Explore with small
bounds first (`--edits 0`, `--kills 1`, one starting edit pair), then grow.
Each violation's trace is the review input: a `LOSS` or `RECOVERY-FAILS`
there is a design finding about the table, not about the model, until shown
otherwise.

## Reached bounds

Every line of the release set exhausts its space inside the 8 GB scope.
The bounds each explorer reaches there:

| Explorer | Release bounds | Largest space |
|---|---|---|
| `carry` | each starting pair; edits 1 and kills 2; or seat 1, resets 1 and kills 1; or edits 1, concurrent and kills 1; created and deleted paths at kills 1 to 2 | 141M states over 49 pairs, 5.7 GB at `--jobs 4` |
| `bracket` | bring-up, advance (also off a tip only the branch reaches, under a backup warrant), switch, detach, commit: 15 edits, 15 moves, 15 kills, concurrent; set-aside: edits 1, moves 1, kills 3, a rerun, concurrent | set-aside 15.7M states, 3.9 GB |
| `restore` | each target at edits 1, moves 1, kills 1; working, next-commit, merge and whole at edits 2, moves 1, kills 2, concurrent; each `Paths` target of a set-aside at edits 1, moves 1, kills 1 and at edits 1, kills 1, concurrent | set-aside merge concurrent 3.2M states |
| `integrate` | replay over 2 repos at kills 2, hand 1, moves 1; copy and merge over 2 repos at kills 3, hand 2, moves 1; replay over 1 repo at kills 4, hand 3, moves 2; replay and copy concurrent at kills 2, hand 2, moves 1 | copy 12.0M states, 673 MB |
| `update` | 3 repos, 6 kills | |
| `birth` | 6 kills, pinned and unpinned | |
| `adopt` | 2 members and the project across filesystems, 6 kills, 4 edits | 3.1M states, 157 MB, 12 s |
| `partial-abort` | 3 targets, 6 kills, 3 holds, held or interrupted | |
| `claim` | 2 waiters, budget 4, 4 record changes, 2 kills, 2 pins, a lost record, with and without locks | |
| `trash` | 8 kills, 4 edits | |
| `migrate` | 3 workspaces: all starting dimensions across six lines, kills 2 to 10, edits 0 to 2, concurrent | marker, hold, file, ledger and record at kills 3, edits 2: 26.8M states, 945 MB |
| `workweave-delete` | 10 kills, 3 edits, deleted or retired by a landing | |
| `member-move` | 8 kills | |
| `clear` | 8 kills, 4 edits | |
| `checkouts` | create at edits 12, commits 8, kills 12; remove at edits 10, commits 6, kills 10, with and without consent; each concurrent | remove with consent 25.8M states, 1.7 GB, 6 minutes |
| `recovers` | 4 calls | |
| `linked` | every plan and leftover marker at 15 edits, 15 kills, concurrent | 293K states, 46 MB |
| `seats` | 8 operator moves | 16.3M states, 1.0 GB |
| `one-run` | 9 steps | 13.7M states, 6.0 GB, 37 s |

Fifteen is the most a budget count holds; where an explorer reaches it,
its reduced space has stopped growing with the budget, so the bound covers
any number of those actions. The next step past each other bound leaves the
cap: set-aside at edits 2, moves 1, kills 3 takes 27.9M states and 6.4 GB.
Replay over 2 repos runs in the release set at kills 3, hand 2, moves 1
(151.4M states, 8.8 GB, 22 minutes), the one line whose scope is declared
larger, with `--memory-max 16G`, and at kills 3, hand 1 (42.0M states, 2.2
GB) and kills 2, hand 2 (33.9M states, 1.4 GB).

## What it does not model

- Contents are tokens, so a re-merge that produces the right token by a
  wrong route is not caught (re-planning a writing carry instead of
  finishing it is not caught).
- A kill inside the write of C1's backup ref, leaving its `.lock`.
- Two rwv processes on one checkout: the hold excludes them by
  construction, so the model has one live call at a time; the git a killed
  rwv leaves running is the second actor.
- Windows' job objects, filesystems without advisory locks, and leader-pid
  reuse.
- One file per linked checkout.
- A member's birth is one member, its clone one step: a clone a kill cuts
  short, leaving a partial directory, and two members born in parallel are
  not modeled. The birth's switch is one marked step; its own bracket is
  `bracket.rs`'s.
- An integration's contents are one conflicting path; picks are at most
  two per repo, and a merge is one. A merge's or copy's empty pick, a
  rename, a VCS step that fails without a kill (a hook, a refused
  fast-forward), and an operator's commit on a member's branch during a
  stop are not modeled; one on the project's branch is.
- A kill of git's process group after git moved a replay's `--exec` line
  to its done list and before the line's append leaves that pick's pair
  unrecorded, since a continue does not run the line again: the record
  then reads `complete: false` with no operator action, and the relock
  refuses, naming `--take-as-finished` and `rwv abort`. It is explored and
  safe (nothing is lost or misrecorded); it costs only the operator's
  choice.
- For `CreateCheckout`: the registration and the directory are written in
  one step, so a kill between git's own registration write and its `mkdir`
  is not reached; a branch the new checkout is born on, and another
  checkout taking it, are not modeled. For `RemoveCheckout`: the index
  (an edit is a file), and a checkout on a branch, whose commits the branch
  keeps reachable, so only a detached HEAD's commits are at stake.
- `recovers` declares no reductions.
- For `adopt`: a member already in the destination's pool, whose incoming
  clone stays at the source;
  the `clone-topology` refusal before anything moves; an operator's edit
  while a verb runs.
- A set-aside taken from a set-back checkout: the carry explorer sets a
  checkout back and sets edits aside, but not the one from the other.
- `BringTo::TakeFilesAsEdits` (`rwv doctor --fix --take-files-as-edits <checkout>`):
  one compare-and-swap ref write under the checkout's hold after its
  re-read, writing no file and leaving no marker, so a kill leaves it whole
  or unwritten and its race is the hold's, which `hold.rs` explores; and a
  set-aside over a checkout whose standing reads `Unknown`. The code's
  tests cover both.
- A rerun of `restore_backup` with other arguments over a `RestoreBackup`
  marker a kill left standing: the restore explorer reruns with the same
  arguments only.
