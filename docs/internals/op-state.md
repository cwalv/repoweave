# Op-state records

> **Implementation, not interface.** Nothing in this document is a stable
> surface: the structures described here may change without notice, and
> operating on them directly — with shell tools, file edits, or git commands
> against rwv-managed state — is not supported. Operations on or between
> workweaves go through rwv verbs. If you need an operation no verb provides,
> that is a UX gap: file it rather than working around it at the file level.

The on-disk records `rwv sync`, `rwv land`, `rwv cherry-pick`, `rwv member move`,
`rwv adopt`, and `rwv pull` and `rwv update --remote` with `--merge-upstream` or `--reset-to-upstream` use
to make a multi-workspace operation resumable across a crash. Written and cleared by the verbs; read on
`--continue` and by `rwv abort`.

Nothing outside `rwv` should parse these. A plugin that needs to know whether an
operation is in flight calls back into `rwv` — `rwv status --json`, and probe
the field rather than gating on a version. [`../reference/plugin-protocol.md`](../reference/plugin-protocol.md)
names both files under the write prohibition; the field tables below exist for
someone changing `rwv`'s own resume logic, not for a consumer.

## `.rwv-op` — owner op-state record

Written at the **initiating workspace** (the owner) when one of those
operations starts. Holds all op parameters plus the current phase.
It is the sole copy of mutable op state. Cleared on success, precondition
refusal, and after `rwv abort`; preserved on phase failure so `--continue` and
`rwv abort` can resume.

Schema v11. One number names one shape in every tagged release: no tag ships
a number another tag shipped with a different shape (releases up to 0.25.0
wrote no `schema` at all, which every reader refuses). Between two tags the
number moves once, at the first shape change after the earlier tag, and each
later change before the next tag re-pins the digest beside that number: the
builds between two tags are not releases, and a record two of them disagree
on reads as unreadable, never in part. A test in `op_state` pins the pair
`(OP_RECORD_SCHEMA, digest)`, the digest taken over the declarations the wire
record reaches in that file, `vcs.rs` and `manifest.rs`, so a field added,
removed, renamed, retyped or given a serde attribute there fails it until the
pair is pinned again; which of the two moves is the rule above, held by
review, since the test cannot see which tag last shipped the number. Every reader refuses a record whose `schema` is another number or
absent, and one that does not parse whole, as `unreadable-op-record`: a
field this release does not know (every struct and every data-carrying enum
of the record denies unknown fields), one missing, a value of another type or
variant. Where the header reads, the refusal names the release that wrote it
(`release`, or "a release before" the running one for a record that has
none): it is finished or aborted with that release, or ended here by
`rwv abort --discard-unreadable-record`, and nothing of it is read; no verb
acts on part of a record. JSON. The top-level keys are mandatory, so a record
missing one fails to parse rather than defaulting; inside `take_in`, fields
marked `serde(default)` in `TakeInRecord` read as empty when absent.

```json
{
  "schema": 12,
  "release": "0.27.0",
  "id": "1779769917405921588",
  "verb": "land",
  "history": null,
  "project": "web-app",
  "source": "/abs/path/src",
  "target": "/abs/path/tgt",
  "retire": false,
  "phase": "replay",
  "backends": { "(project)": "git", "github/chatly/server": "git" },
  "engine": "git",
  "started_at": "2026-06-10T21:14:03Z",
  "take_in": { "…": "the fields of `TakeInRecord`" }
}
```

The record holds what the op was asked to do, what it found as it planned, and
a journal of the steps it set out to make true. It never holds what a step did:
each step is journaled before the VCS call that performs it, and `--continue`
reads the repo to learn what the call came to, through the step's record in
the store, keyed by the op's id and the step's number (`RecordKey::Op`).

The tables below hold every persisted field of each record type, and a test
in `op_state` ties each table to the declaration it describes: a field
added to or removed from a type fails it until the table agrees.

#### `OwnerRecord`

Declared as `WireOwnerRecord`, the flat shape `OwnerRecord` is written as.

| Field | Description |
|---|---|
| `schema` | The record schema, `12`. A record carrying one an earlier release wrote, or none, is refused as `unmigrated`; any other as `unreadable-op-record` |
| `release` | The rwv release that wrote the record |
| `id` | Unique operation identifier (nanosecond wall-clock string). Shared with savepoint refs and lease files |
| `verb` | Which top-level verb started this op: `sync`, `land`, `pull`, `update-remote`, `cherry-pick`, `member-move` or `adopt` |
| `history` | The `--history` the op was run with for one run (`linear`, `merge`, `ff-only`), or `null`. It governs a repo only where the target records no `history` for it, and `--continue` re-applies it |
| `project` | The project the op operates on. Both `source` and `target` are resolved under it; neither workspace's `.rwv-active` is consulted, since an operator may retarget a pointer while the op is parked. `rwv abort` reads it to know which manifest to enumerate on each side |
| `source` | Absolute path of the source workspace |
| `target` | Absolute path of the target workspace. For `sync`: same as the owner workspace. For `land`: the workspace that has the target checked out, or `null` where it is checked out nowhere and the landing moves it as refs (no workspace is leased then; the project repo's entry in `take_in.receiving` is `{"moves": {"as-ref": {"create": false}}, …}`) |
| `retire` | Whether `--retire` was passed |
| `phase` | Current phase in execution order: `replay` → `relock` → `advance-target` (land only) → `retire` (`--retire` only) |
| `backends` | The backend of each repo the op may move, as its project declares it, keyed as `receiving` is (repo path, or `(project)`), so `--continue` and `rwv abort` open each repo with the backend the op did |
| `engine` | The engine the op started on, `git` or `jj`, which alone continues or aborts it. Every build writes it; one without the engine a record names refuses its `--continue` and `rwv abort` as `operation-on-other-engine` |
| `started_at` | RFC3339 UTC timestamp when the op started |
| `take_in` | The verb's plan and its journal: a `TakeInRecord`, below, or `null` |

#### `TakeInRecord`

Every key is written. A repo key is the repo's path relative to the workspace
root, or `(project)` for the project repo (the flag spelling `projects/<name>`
is the operator's, and is not stored).

| Field | Description |
|---|---|
| `merge_upstream` | `pull` and `update-remote`: `--merge-upstream` was passed. `--continue` re-applies it |
| `reset_to_upstream` | The repos `--reset-to-upstream` named, spelled as an operand |
| `roles` | The `--role` selection `--continue` re-applies |
| `repos` | The `--repo` selection `--continue` re-applies |
| `dirty` | `update --remote --dirty` was passed |
| `commit` | `update --remote --commit` was passed |
| `message` | The `-m` message for `--commit`, or `null` |
| `no_materialize` | `--no-materialize` was passed |
| `upstream_tips` | The upstream tip each repo was merged or reset against, as the op's fetch left it, so a resumed op acts on the tips the first run planned. For `sync`: the tip each member takes in (its merge source) and, under `(project)`, the tip of the branch taken in |
| `sync_from` | For `sync`: the branch it takes in, `{"kind": "target" or "from", "branch": ...}` |
| `reset_to_target` | The repos `sync --reset-to-target` named, spelled as an operand |
| `source_tip` | For `land`: the source's project tip the landing composes from |
| `relocked` | For `land`: the tip of each member the source's lock was behind, read once before anything moved and recorded by the landing's project commit; a `--continue` reads it, never re-reading the members. Omitted while empty |
| `allow_member_change` | The repos `land --allow-member-change` named, at the start or by a `--continue` |
| `receiving` | For `land`: the one map of the landing's receiving branches, holding under `(project)` the target branch and its tip and under each planned member's path its receiving branch, that branch's tip as the landing read it, and how the landing moves it. A `Receiving`, below. A `land` record without the target's entry here is refused on `--continue`, naming `rwv abort` |
| `realigned` | The members of the target's workspace a landing moves only by re-pinning them, which aligning that workspace then moves |
| `left_behind` | For each declared-branch change a landing makes, the commits the old branch keeps. A `LeftBehind`, below |
| `planned_reports` | What the op found as it planned and as it read what it takes in (a `LandingReport`: the type's variants and fields are in `src/op_state.rs`), so a resumed op reports it again. Never a move the op made, which is read back from its steps |
| `steps` | The journal: each step the op set out to make true, in the order journaled, written before the VCS call that performs it. A `Step`, below |
| `next_step` | The number the next journaled step takes. A step's number is never reused within its op, journaled again or not |
| `pick` | For `cherry-pick`: the port, and each member's copies. A `PickRecord`, below. `null` for every other verb |
| `moving` | For `member-move`: the destination project and the repos it carries. Absent for every other verb |
| `adopt` | For `adopt`: the plan, an `AdoptPlan` (in `src/adopt.rs`): the source weave, the projects, each member clone it moves with its backend, the members whose clone in this weave stands in for the incoming one, the workweaves it re-points, and the project each weave selected before it. Omitted for every other verb |
| `merged` | The repos the op integrates by a merge commit (first parent the feature's, or the receiving tip's for a landing) rather than a rebase, as the target's `history` setting or a range holding a merge decided at plan time. Every other repo that still needs more than a fast-forward when the op acts, a `--continue` included, is judged again from the repository as it then stands: the setting recorded at the tip taken in, else the run's `--history`; a range now holding a merge is merged; a rebase refuses a declared branch and a dependent it cannot carry along, before anything is rewritten |
| `carried_from` | For `sync`: the repos whose own commits it carries across a branch rewritten under them, each with the base they begin after (the workspace's recorded `took_in`, or the commit a one-run take of a landed branch recorded where that is newer, else the lineage base), so a `--continue` replays the same range. Omitted while empty; absent reads as nothing carried |
| `one_run` | For a `sync` of a branch that holds takes of others for one run or makes one, a `land` into a branch other than the record's target, and a `land --taken-own`: a `Recorded` (in `src/one_run_take.rs`): the op's branch, what `--taken-own` and `--taken-landed` stated, and the takes the branch held as the op began, which `rwv abort` puts back with every landing stamped on them, and every commit a replay made of what they landed, since. Omitted for every other op |
| `dropping` | For `sync`: the members the source's entries lack, whose checkouts a prune may remove while the record stands, so each has a starting state filed and `--continue` and `rwv abort` read the same set. With the members that hold an `upstream_tips` entry, the only members a sync files one in. Omitted while empty; absent reads as nothing dropped |
| `abort_begun` | Set by `rwv abort` before it moves anything. `--continue` refuses a record that holds it, so a refused or interrupted abort leaves an op only `rwv abort` takes up |
| `retire_stopped` | The retire was judged and refused and the process that ran it ended, which lets `rwv abort` typed in the target's workspace take up a landing that released it there. A retire killed leaves it unset |
| `cleanup_begun` | Set by a landing before it drops its first starting state, when everything it moves is in place. Only with it set does `rwv abort` take a starting state that is gone as dropped by that cleanup; absent until then |
| `manifest_stop` | The stop the op is at with `rwv.toml` unmerged or its text merge checked. A `ManifestStop`, below. Omitted while none |
| `manifest_kept_working` | A continue settled the check's stop at `rwv.toml` with `--keep working`, so the project commit a `cherry-pick` makes holds the working file as it stands, entries and `history` included. Omitted while unset |
| `take_as_finished_consent` | Whether the continue running now was typed with `--take-as-finished`, journaled as each continue of a landing or a sync starts |
| `taken_as_finished` | Each repo whose rebase result no record accounts for, keyed by repo, with the tip a `--take-as-finished` continue took as its result. Omitted while empty |

#### `Step`

| Field | Description |
|---|---|
| `n` | The step's number, which keys its record in the store |
| `intent` | What the step sets out to make true, tagged by its kebab-case variant: `replay` (a `Rebasing`), `merge` (a `Merging`), `copy` (a `Copying`), `carry` (a `Carrying`), `move-ref` (a `RefMove`), `write-ref` (a `RefWrite`), `create-ref` (a `CreatedRef`), `advance-in-place` (an `InPlaceMove`), `advance-in-target` (`{repo, to}`: a checkout of the target's workspace advanced to `to`), `make-in-target` (`{path}`: a member checkout made in the target's workspace), `settle` (a `Rebasing`: the project replay whose `rwv.toml` the operator settled at a check stop, so its tip is not judged again), `relock` (a `Relocking`), `attach` (`{checkout, branch}`: the checkout attached to `branch`, or detached where `null`) and `linked` (a `LinkedWrite`) |

With the steps' own records they are what `rwv abort` reads to tell the op's
own operation in progress from one the operator started: only an operation that
takes in what a journaled `replay`, `merge`, `carry` or `copy` does is canceled
as the op's. `rwv abort` restores a target repo or branch a step names and
leaves every other one there where it stands, a repo stopped in someone else's
rebase or merge included. A creation is journaled before the branch is created,
so abort undoes whichever step a stop interrupts.

The `rebased` backups of the branches the op rewrote are not journaled: they are
re-derived from the `replay` and `carry` steps and the stores (`backup::made_by`).
One of a branch found unpublished is dropped once the op completes, and one of a
published branch stays until the republish replaces its push branch; one of a
carried branch whose replay dropped a commit stays too, since no rebased commit
holds that one's work. Abort drops every `rebased` backup a branch reaches once
it has restored, and names, on a line of its own, each one it leaves holding a
commit no branch reaches.

#### `Rebasing`

| Field | Description |
|---|---|
| `repo` | The repo whose branch is replayed |
| `branch` | The branch replayed |
| `base` | The commits `base..from` are replayed. A branch moved to `onto` with nothing replayed has `base` at `from` |
| `from` | The branch's tip before the replay |
| `onto` | The commit the replay lands on |

#### `Merging`

| Field | Description |
|---|---|
| `repo` | The repo whose checkout the merge starts in |
| `source` | The commit it merges in |

#### `Copying`

| Field | Description |
|---|---|
| `repo` | The repo whose checked-out branch the copies go onto |
| `commits` | The commits copied, oldest first |
| `mainline` | The parent number each is copied against, where set |

#### `Carrying`

| Field | Description |
|---|---|
| `repo` | The dependent's repo |
| `branch` | The dependent's branch carried onto its target's new tip |
| `checkout_on` | The branch the checkout the carry replays in was on, which it is put back on once the replay ends |
| `base` | The commits `base..from` are replayed |
| `from` | The branch's tip before the carry |
| `onto` | The tip it is carried onto |
| `reuses` | The number of an earlier step carrying the same commits onto the same tip, whose composed result this one takes; omitted while none |

#### `RefMove`

| Field | Description |
|---|---|
| `repo` | The repo |
| `branch` | A branch moved as a ref (no checkout has it attached), or the branch a checkout holds that a reset moves |
| `to` | The tip it moves to. Where it moved from is its branch savepoint |

#### `RefWrite`

| Field | Description |
|---|---|
| `repo` | The repo |
| `branch` | A receiving branch no checkout holds, moved as a ref by a landing |
| `to` | The tip written, against which abort judges whether something else moved the branch since |

#### `CreatedRef`

| Field | Description |
|---|---|
| `repo` | The repo |
| `branch` | A branch the op created, checked out nowhere, which `rwv abort` deletes |
| `at` | The tip it was created at, filed as a branch savepoint before the landing moves it, so abort's restore puts it back there first |

#### `InPlaceMove`

| Field | Description |
|---|---|
| `workspace` | The third workspace whose clean checkout the landing fast-forwards in place |
| `repo` | The repo |
| `to` | The tip it moves the checkout to. Kept apart from advances in the target, so one member moved in both is two steps |

#### `Relocking`

| Field | Description |
|---|---|
| `onto` | The project checkout's tip the relock was read at, which the lock commit goes onto |
| `members` | Each member checkout's tip the relock records, by repo path. Consumed by advance-target and by the landing's target judgment at abort |

#### `LinkedWrite`

| Field | Description |
|---|---|
| `repo` | The repo whose checkout is made or removed |
| `store` | The store the checkout is linked to |
| `dir` | The checkout's directory |
| `kind` | `create` or `remove` |
| `done` | Set once the write is seen through |
| `kept` | For a `remove`: the restore points it kept of what the checkout held. Omitted while empty; absent reads as none |

#### `ManifestStop`

| Field | Description |
|---|---|
| `kind` | `checked` (the VCS merged the text without a conflict and the check stopped it) or `conflicted` (the VCS left regions in conflict). A `checked` stop is held here alone |
| `working` | The file as the stop left it |
| `sides` | The sides of `rwv.toml` the stop settles between as the stop read them on entering it, or why a side is not text |

Journaled as the stop is entered and cleared when a continue takes it past. See
the stops in [the phase machine](./sync-phase-machine.md#the-rwvtoml-stops).

#### `Receiving`

| Field | Description |
|---|---|
| `branch` | The receiving branch in the target's workspace |
| `tip` | That branch's tip as the landing read it |
| `moves` | How the landing moves it: `"in-checkout"` (composed onto the tip, then fast-forwarded in the target workspace's checkout, which must be on that branch), `{"as-ref": {"create": ...}}` (composed, then moved as a ref no checkout holds, created at the tip first when `create`), `{"in-place": {"workspace": ...}}` (composed, then fast-forwarded in place in the clean checkout that workspace, neither the source nor the target's, has of the member, the landing holding a lease on that workspace until it releases the target and a savepoint of that checkout and of its receiving branch under `<id>-in-place`, from which abort restores the branch as a ref where the checkout has since gone or left it), `"enters"` (a member the target lacks: its branch created at the tip, its pin in the feature, nothing composed) or `{"follows": {"create": ...}}` (takes the tip, merging nothing, the branch not moved, and created at the tip first when `create`). Advance-target and `--continue` check and move each of these by its name, to the repo's relocked tip, or to `pinned` |
| `pinned` | The feature's pin of a member the target does not list, where the member's checkout is beyond it and the pin was put back by name: nothing is composed, and the branch fast-forwards to this commit. Omitted where there is none |

#### `LeftBehind`

| Field | Description |
|---|---|
| `repo` | The repo whose declared branch the landing changes |
| `vcs_type` | The repo's backend |
| `was` | The old branch |
| `now` | The new branch |
| `feature_pin` | Whether the commits listed are those the feature's pin reaches, the landing keeping the target's declared branch; else the target's pin's |
| `commits` | The commits the old branch keeps |
| `checkout` | Where the new branch is checked out once the landing aligns the workspace on the target; `null` where the target is checked out nowhere |

#### `PickRecord`

For `cherry-pick`, the port as planned.

| Field | Description |
|---|---|
| `rev` | The project commit ported |
| `mainline` | The parent it is ported against, from 1, where it is a merge |
| `except` | The repos `--except` named, spelled as an operand |
| `members` | Each `owned` or `fork` member's copies, in the order they run: a `MemberPick` |
| `carried` | Each carried `dependency` or `reference` member's pin |
| `excepted` | Each excepted member's recorded tip |
| `head` | The project repo's tip when the port was planned |

#### `MemberPick`

| Field | Description |
|---|---|
| `repo` | The member |
| `commits` | The commits to copy, oldest first |
| `mainline` | The parent number each is copied against, where set |
| `left_out` | The commits of the range the branch already held, not copied |
| `branch` | The branch the copies go onto |
| `start` | The checkout's tip the port was planned on |

Each step is journaled before it moves a repo, and `--continue` reads the repo
to learn what the step did: a copy in progress is finished; a member one commit
past where the port left it, that commit recording the copy started as its
source, holds that copy, and a project repo one commit past `head` recording
`rev` holds the project commit; a project repo still at `head` with no copy in
progress has the copy made again. Any other tip, such as a commit made by hand
at the stop, is taken in: a member's copies go on from it, and the project
commit is made on it, `head` moved to it; `--continue` refuses only a member on
another branch than `branch`. A repo whose savepoint is missing gets one before
it moves, where it still sits at its planned tip, so `rwv abort` restores a
member the port moved.

#### `PinTakenIn`

A member's pin as a landing's take-in of the target's upstream changed it.

| Field | Description |
|---|---|
| `repo` | The member |
| `was` | The pin before, or `null` |
| `now` | The pin after, or `null` |
| `backward` | `now` does not descend from `was` |

#### `EntryTakenIn`

A member's entry as a landing's take-in of the target's upstream changed it.

| Field | Description |
|---|---|
| `repo` | The member |
| `change` | What happened to the entry |
| `fields` | Each field that differs, as `<field>: <was> -> <now>` |

Lives at the workspace root (same directory as `.rwv-active`). Source:
`src/op_state.rs`.

### `pull` and `update --remote`

These two take the owner record with `source` and `target` both the workspace
they ran in, and no leases. Their phases are `replay` (the member merges, the
resets, the project merge up to its commit) and `relock`. Each checkout the op
may move gets a savepoint under the op's own id, and one that cannot be filed
stops the op before anything moves. A branch the op moves as a ref, because no checkout has it
attached, is journaled as a `move-ref` step (repo, branch, the tip it moves
to), then filed as a branch savepoint under the op's id where none is filed
for it yet, then moved. `rwv abort` restores it as one line of its store's
restore: from a tip the op wrote it moves back by compare-and-swap, keeping
that tip first where nothing else reaches it; one at a tip the op did not
write is left where it stands; one a checkout holds at the op's tip, or one
that is gone, refuses the abort with the choice that clears it: freeing the
checkout, or putting the branch back where the op found it. Every step is idempotent: a `--continue`
finishes a merge left staged in a checkout, skips one already made, and
recomputes the rest.

### What the record's refs hold

An op files its savepoints under a key: its id, its id with `-target` on
a `land` target's side, and its id with `-in-place` for each checkout a
landing fast-forwards in place in a third workspace (one per member store,
since a branch is checked out in one place). Under a key there is one savepoint per ref the op may
move: each checkout's, which names the branch the checkout was on
(`refs/rwv/pre-op/<key>/checkout/<branch>`, or `.../detached`), and each
branch a landing moves as a ref (`refs/rwv/pre-op/<key>/ref/<branch>`), filed
at the tip the landing read before it composes. `rwv abort` puts a checkout
the op switched back on its saved branch before any reset, resets no branch
but the one a savepoint names, and only once every checkout is back puts
each branch moved as a ref back by compare-and-swap against the tip the op
wrote. For a landing it first reads every receiving branch it moved, by the
branch's tip wherever it moved it, and every checkout of `T`'s workspace that
aligning moved off the receiving branches by its HEAD, against the tip it
wrote (the `write-ref`, `advance-in-target` and `create-ref` steps) and the tip it found
(`receiving`, or the savepoint): one elsewhere, or a ref-moved branch
checked out outside both workspaces, refuses the whole abort before anything
moves, and `--leave-target` drops the target's savepoints instead of
consuming them.

#### Abort is planned whole, then executed

`rwv abort` plans every write it would make, on both sides, before it makes
any: each checkout's restore (`StoreOps::plan_restore`: a stopped
operation, the checkout's branch and HEAD against its savepoint, the
uncommitted edits a move would discard, who holds the branch it switches
back to), each branch moved as a ref (the same plan, held as the
plan leaves the checkouts), each branch moved in place in a workspace since
gone or in a checkout its operator since moved off it
(`left_off_its_branch`; the branch goes back as a ref and the checkout
stays), each created branch it deletes (judged against the branches as the
restore leaves them: one no other branch would then reach blocks), and each
ref an update moved. What the plan cannot read (a checkout, a branch
savepoint, the other workspace's project) is a blocked step naming what
could not be read. A cancel the VCS would refuse (a path the stopped
operation staged and the working tree changed since) does not block: the
working copy is kept in the checkout's slot, and the cancel then runs
(`clear_first`). The plan
only reads, with one exception: predicting a switch back refreshes the
index's stat data first (`update-index --refresh`), as `git status` does,
so that files written by reflink do not read as edits; a held or unwritable
index lock is reported as a step that could not be read. The plan
is the restore: the restore executes those steps and decides nothing the plan
did not. Any blocked step, or a landing's target judged moved as a unit,
refuses the whole abort with one report naming each obstacle and the one
command that ends the operation; nothing is written, `abort_begun` stays
unset, and `--continue` stays open. A checkout another process holds, or one an rwv
write was cut short in, is no blocked step: the abort restores every other
target, keeps the record, and names what ends it (the rules are in
[`vcs-checkout-writes.md`](./vcs-checkout-writes.md)). The plan is made again under the retaken
claim and lease, judged again, and only then executed. The target's
project-branch write runs first: a later write that loses a race leaves the
target's lock behind its members, every commit on a branch, never a lock
pinning commits the restored members left. `--leave-target` is accepted
exactly where the plan does not restore the target, writes nothing until
the source's plan is unblocked, and gives up the target (its savepoints, the
lease and the claim) only once every source step executed as planned.

Uncommitted edits a move would discard are kept as a backup first in either
workspace of the operation. A checkout whose switch back over edits git
refuses has them kept and cleared first. A submodule's own state is never
in the way: a hard move of its superproject leaves the submodule's checkout
as it stands.

The residual against raw git: each planned write checks, immediately before
it writes, the state the plan judged (HEAD, attachment, the operation in
progress, a branch's tip, its holders) and a branch moves by compare-and-swap,
so a raw git change in between makes that one write refuse, never overwrite;
execution stops at that step, the writes already made stay, and a rerun of
`rwv abort` completes the rest. Git refusing a cancel for any cause the plan
does not read has the same aftermath.

A ref at the key's own name, with nothing below it, is no savepoint: the
store view lists it as unclaimed, and `rwv doctor` reports it as
`unrecognized-starting-state-ref`; `--fix --drop-unrecognized-refs` removes it,
keeping its tip first, and plain `--fix` leaves it. Savepoints live
exactly as long as the record: cleanup drops them with it, over every member
either side listed before the op and after it, and `rwv abort` consumes
them. They are the only refs an op owns. Abort does not attribute a tip to the op:
it keeps whatever a move discards, in a slot. A slot is a backup with a fixed
name, one per branch (`refs/rwv/backup/<branch>/aborted`, mark `aborted`) and
one per checkout (`<branch>/aborted-working-copy`, mark `aborted-working-copy`),
written over what it held, the earlier value staying in the VCS's own history of the slot (for git, the
slot's reflog);
the slots outlive the record and belong to `rwv restore-point`. What goes in them: a
tip a reset moves a branch off where no savepoint or other branch reaches it,
the working copy of a checkout stopped in a rebase, merge or copy, the
uncommitted edits a reset would discard, the commits a detached HEAD holds
that no branch reaches, each `rebased` backup the op made that the restore does
not reach (named, not kept again), and a savepoint's tip no branch reaches when
abort drops the savepoint of a repo it leaves. A savepoint that outlives its record is not
a backup either: `rwv doctor` reports it as `orphaned-starting-state`, and `--fix`
is what turns one that holds the last reference to its commits into a backup.

### Linked writes

A `linked` step is each create or remove of a linked checkout the op makes
while its record stands (`LinkedWrite`: repo, store, checkout dir, `kind`
create or remove, `done`, set once the write is seen through, and `kept`,
the restore points a remove kept),
journaled before the write; the write's marker in the store's shared state
carries the step's `RecordKey::Op`. The op's `--continue` and `rwv abort`
first take up every marker keyed to the op (`finish_own_linked_writes`):
each is finished by the per-path rule and its step marked done. An abort
then makes again every checkout a done removal took, the seat's project
checkout first, then each member, on the workweave's branch where it
stands; a member the restored manifest lists only once the abort has run
is made after it (`remake_removed`). A removed checkout abort cannot make
again, such as one no manifest names, is named with the restore points in
`kept`. Abort removes a checkout the op made
in the target only where a done create of the op names it, never by the
journaled `MakeInTarget` alone. A removal under the op's key of the project
checkout, or of a member the manifest names, refuses a checkout the op filed
no savepoint of under `SavepointKey::Op` on the branch it stands on
(`require_saved`), so abort's restore has that checkout's pre-op state to put
back. A retire's removal of a linked checkout the manifest does not name files
none: abort does not make it again, and what only it held is in the restore
points its removal kept. A marker with no key, or another op's, is
left for the write that meets it to refuse and for `rwv doctor` to report
as `interrupted-checkout-write`.

## `.rwv-op-lease` — thin lease pointer

Written at every **other workspace the op mutates** (never at the owner
workspace). Immutable once written. Provides mutex semantics (prevents
concurrent ops on the same workspace) and a pointer back to the owner record
for `--continue` and `rwv abort`. A landing clears it as its record moves to
`retire` or as it ends, and `rwv abort` of a landing at `retire` writes it
again before it restores. A lease that points at another owner is never
cleared by this op.

```json
{
  "schema": 1,
  "release": "0.27.2",
  "id": "1779769917405921588",
  "owner": "/abs/path/to/owner/workspace",
  "created_at": "2026-06-10T21:14:03Z"
}
```

| Field | Description |
|---|---|
| `schema` | The lease schema, `1`, numbered apart from the owner record's. A lease carrying another, or none, or a key this release does not know, is refused as `unreadable-op-lease`, naming the release that wrote it and the upgrade, and printing the verb that removes it |
| `release` | The rwv release that wrote it |
| `id` | Unique operation identifier. Same as the owner record's `id` |
| `owner` | Absolute path to the owner workspace. Follow this pointer to load the full op state |
| `created_at` | RFC3339 UTC timestamp at which the lease was written. Surfaced by `rwv doctor` as observability-only context, never a decision input |

Lives at the workspace root of the non-owner mutated workspace. Source:
`src/op_state.rs`.

## Where else to look

- [`../reference/formats.md`](../reference/formats.md) — the published entry for
  both files: what they are, which verbs write and clear them.
- [`../how-to/resume-or-abort-mid-op-sync.md`](../how-to/resume-or-abort-mid-op-sync.md)
  — the operator-facing recovery path (`--continue`, `rwv abort`).
- [`../explanation/joints/sync-semantics.md`](../explanation/joints/sync-semantics.md)
  — the phase machine these records persist.
