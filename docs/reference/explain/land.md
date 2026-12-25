# rwv land

## Purpose

Land the checked-out feature into the branch its record lands into (its
target): the work is composed in this workspace, then the target and each
member's receiving branch fast-forward where the target is checked out, or
move as refs where nothing has it checked out. The
target is the record's, or `--target <T>`'s for one run; the record is
unchanged. A declared branch lands nowhere: it refuses as `target`
`no target`, naming `rwv branch set-mode <W> feature --target <T>`.

Every refusal is judged before anything moves, and all of them are reported
together, the source's own (its edits, its alignment, its lock) included when
nothing could be landed into. Then, under an op record:

1. **Compose (replay).** Each `owned` or `fork` member that holds commits its
   **receiving branch** lacks is moved, the target listing it or the feature
   adding it where that branch exists: composed onto the tip
   of that branch, its branch named after
   the target when the target is itself a feature, else the branch the merged
   entries declare, read as the newer of that branch and its upstream. A
   member holding nothing that branch lacks is not moved and keeps the
   target's pin, unless the feature changed that pin, which the relock then
   takes. Commits a moved member's receiving branch holds beyond the target's
   pin, and commits the new pin of a member it does not move holds beyond
   it, are listed before composing: the landing pins them into the target.
   Under `--json` each is in `reports` as `beyond-pin`, and a member not
   moved has the outcome `no-op`.
   A member whose work that branch
   lacks lands as the target's `history` setting says, read from the target's
   own `rwv.toml` (the member's entry, else the top level): under `linear` its
   work is rebased onto the branch's tip after a `rebased` restore point; under
   `merge` a merge commit joins them, the receiving branch's tip as first
   parent; under `ff-only` it refuses as `history` `not fast-forward`, naming
   `rwv sync`, where the rebase happens. A member whose branch already holds
   the receiving tip on its first-parent chain needs no setting: the
   receiving branch fast-forwards. One holding it only through a merge's
   second parent (after `rwv sync`, or `rwv sync --from`) lands by a merge
   commit, first parent the receiving tip, under every setting. A range a rebase
   would replay that holds a merge commit is never rebased: it lands by a
   merge commit instead, reported `merged`. The project branch is composed
   with the target's tip, again the newer of the target and its upstream, the
   same way by the target's top-level `history`. A target or receiving branch
   behind its upstream is so taken in, fast-forward only, and the
   landing reports what it took in of the target's upstream: its commits,
   each pin they changed (`re-pinned` where the new pin does not descend
   from the old) and each member entry they changed (`member-changed`). Each
   pin of the target's lock, or of its upstream's, that this clone lacks
   refuses (`pin` `unreachable`), naming `rwv fetch`. A declared branch the
   upstream changed is taken in as a ref, and the target's workspace moves
   onto it when it aligns. Every composition
   happens in this workspace; nothing outside it moves. Where a repo needs a
   setting and the target records none, the landing refuses as `history`
   `unset`, unless `--history` gives one for this run.
2. **Relock.** The lock is recorded and committed: each member's pin merged
   three ways against the merge base's lock, every composed member at its
   composed tip. A `dependency` or `reference` member takes the pin the merge
   gives it. A project branch composed by a merge gets one commit, the merge
   (first parent the target's tip), and it carries this lock, so it pins
   each member's landing merge.
3. **Fast-forward (advance-target).** Where the target is checked out, each
   receiving branch fast-forwards in its checkout, then the target's project
   branch: each the branch the landing planned, to exactly what was composed
   and recorded, never a commit made in this workspace since. Nothing there
   is ever rebased or merged. A receiving branch checked out in a third
   workspace, the primary or another workweave, whichever project it
   presents, fast-forwards in place in that checkout, which must be clean
   (`edits`); the landing leases that workspace until it releases the target,
   and `rwv abort`, run in the landing's own workspace or in a workspace the
   landing leases, puts that checkout back with the rest (one its operator
   has since moved off the branch onto a tip the landing did not write is
   left as it stands, the branch put back as a ref): it rolls the landing
   back whole, or refuses before anything moves, naming what is in the way and
   the command that ends it. A
   receiving branch checked out anywhere else refuses (`checkout`). For a
   project the target's workspace does not present, a member the presented
   project shares is that project's checkout there: the landing judges
   neither its pin nor its alignment, fast-forwards it only where it is on
   the receiving branch, and otherwise moves the receiving branch as a ref
   or in place; the alignment that follows names `rwv activate <p>
   --update` for a shared member it may not move, and each `rwv` choice it
   prints for the target carries `--project <p>`. Where the
   target is checked out nowhere, it and
   each receiving branch move as refs instead, each by compare-and-swap
   against the tip the landing read; one another verb moved since stops the
   landing as `target` `moved mid-operation` with the refs already moved left
   as moved, and `rwv abort` puts each back from its starting state. The target
   is then reported `push-branch` `ahead` where its push branch lacks the
   landing, naming `rwv push --branch <T>`; under `--json` it is in
   `reports` as `push-branch-ahead`. A resumed landing repeats every report.
4. **Align.** The workspace with the target checked out aligns its members as
   `rwv update` does, storing the entries without reporting them; then this
   workspace's members follow the target's new pins. From the primary, where
   the target landed as refs, the primary switches to the target first. A member alignment leaves
   where it was is reported: by the state that kept it there, with that
   state's choices, or else with `rwv update --project <project>` there to
   finish it. A member the target's workspace shares with a project it
   presents stays where that project has it.
5. **Retire** (`--retire`). The workweave is removed, and the deletion rule
   decides each of the feature's branches: one that landed is deleted, one
   that did not survives and is listed with its reason. From the primary
   nothing is removed, and the rule applies to the branches of the feature
   it landed. Before anything is removed, each branch whose record lands into
   the feature is recorded as landing into the target the feature landed
   into, one line each: `rwv land: '<dep>' now lands into '<T>', where
   '<feature>' landed`, naming the `rwv -C <workspace> update` that accepts the
   new record where the dependent is checked out. That workspace reports
   `target` `record changed` until it does. When the workweave
   was the directory the verb ran in, the last line names the workspace to
   continue in. Entries of the workweave's root that nothing declares
   disposable stop the retire after the landing, listed, with the workweave
   in place (`unrecognized-root-entries`); so does a store nested in a
   checkout, a submodule's or a clone's somebody made there, holding what no
   remote is confirmed to have. `rwv land --continue` retires it once
   nothing refuses, or with the flag the stop names. An untracked file in a
   checkout stops it as `edits` `dirty`, listing each path: generated output a
   repo should never hold goes in that repo's `.gitignore`, and work to keep
   is committed, then `rwv land --continue` (or, before the landing, `rwv land
   --retire` again).

Before anything is judged, `rwv land` reads the checked-out branch's record,
with the records remotes' as last fetched merged in. A record that differs from
the one this workspace last saw, and that this workspace did not write, refuses
as `target` `record changed`, with the old and the new value, until `rwv update`
accepts it or, where the old target still has a record, `rwv branch set-mode`
restores the old value.

**The `as` check.** A feature's record stores the target's mode when it was
written. A target used another way now refuses as `target` `mode changed`:
rebind the feature (`rwv branch set-mode <W> feature --target <T>`) or restore
the target's mode (`rwv branch set-mode <T> <as>`). A landing is never
redirected. `--target <T>` takes the target's mode now.

**A record published on a remote** names a target this machine reads only
through that remote: the target published there, and a local branch of that
name taking in from that branch there, or configured to publish there and
taking in from no branch of another name. Anything else, a local branch with
a foreign upstream included, refuses as `target` `gone`, never landing into an
unrelated branch that shares the name. A target that exists nowhere refuses
the same way. The recovery rebinds the feature onto a target the operator
chooses, `rwv branch set-mode <W> feature --target <T>`, listing the
candidates nearest first: every recorded branch but the gone target and the
branches that land into the feature, which the rebind would refuse as a
cycle. A sole candidate is named in the line; where none qualifies, the
choice is `rwv branch set-mode <W> declared`.

**The lineage rule.** A member holding work its receiving branch lacks moves
only when that branch contains its base: the newest commit of its first-parent
chain that a lock in the target's history pins. Otherwise the landing refuses as
`pin` `off lineage`, listing the base and the branch, with the fact
`patch-equivalent` where commits on that branch carry the same changes. It
refuses the same way, whatever the lock history shows, where this workspace
recorded taking in a commit of a repo from the target and the target was
rewritten since, so that commit is no longer on it: what the source holds below
that commit are old copies of commits landed anew, and `rwv sync` first
carries the work onto the rewritten target. It refuses the same way where the
source took in a commit of a repo from another branch `<b>` for one run (`rwv
sync --target <b>`) that the target lacks, and the target holds a landing of
`<b>`: `rwv sync` first carries only the source's own commits. So it does where
the source landed into `<b>` for one run (`rwv land --target <b>`) and the target
holds what a replay made of that commit: what the source holds of it is an old
copy. While the target holds nothing made of it, because `<b>` has not landed or
gave the work up before it did, those commits are the source's own and land as
its work, which the landing says. Where the target holds no landing of a `<b>`
the source took in, it refuses as `pin` `taken for one run`, listing `<b>`'s
commits the source holds. A landing of `<b>` records where it landed for each
branch that took it in so. Where none is recorded, because `<b>` was abandoned or
landed by a way rwv did not see, say which is true: `rwv land --taken-own <b>`
lands what the source took in of `<b>` as the source's own work and lets the take
go, and `rwv sync --taken-landed <b>` first carries only the source's own commits
onto the target, keeping the rest in a restore point.
A pin
this clone lacks does not decide the base, and the landing contacts no remote
for it. Where a lock commit of the target's history that the source's project
branch does not reach holds it (a lock written since the two branches parted),
the landing reports it once, as `history pin absent` (under `--json`,
`history-pin-absent` in `reports`), naming the pin and its lock commit: this
clone does not hold it, and `rwv fetch` and a rerun judge it. A lacked pin
from before the branches parted is not reported. So a landing made on a clone
that lacks a pin can pass work that a clone holding the pin refuses as `pin` `off
lineage`: with the note where the pin is from since the branches parted, and
silently where it is older, as for work carried onto a published branch the
target moved off before then. That work was built on commits the target
dropped, and the landing brings them back, as merging them would in
single-repo git. `rwv sync` first catches either case wherever a branch or tag
of the member's remotes still holds the pin.

**The source's lock.** A member whose checkout is beyond its pin is relocked
forward at op start, after the starting states, so `rwv abort` rolls the relock back
with the rest; one line per member names the pin it took. A member whose relock
would move its pin backward refuses as `pin` `backwards`; one with no pin as
`pin` `none`.

A member whose checkout is gone from the source refuses as `workweave-drift`
where the feature holds a commit of it that has not landed: the pin the feature
moved, or, for an `owned` or `fork` member, the tip of the feature's branch.
`rwv update` brings the checkout back on that branch. A member the feature
holds nothing of lands with its checkout absent.

**The target's checkouts.** A receiving branch holding commits beyond the
target's pin that no live lock and no remote reaches refuses as `pin`
`unpinned`, naming `rwv lock --commit` in the target's workspace: the landing
would pin work the target never recorded. Commits another live lock pins, or a
remote holds, are pinned by the landing. A receiving branch that does not reach
the target's pin refuses as `pin` `not on declared branch`. These, the
receiving branch's own `push-branch` `diverged` and its checkout where the
target is checked out are judged for moved members only; a member the landing
does not move is left as it is. A member the feature adds has no pin in the
target to reach, and its checkout in the target's workspace is no alignment
of the target's: off the receiving branch there, that branch moves as a ref,
and aligning the target's workspace checks it out. Where the target is checked out, the edits
there are judged in each repo the landing moves: the project repo, each
receiving branch's checkout, and each member whose pin the landing changes,
whose checkout aligning moves; `--continue` judges them again before it
relocks.

Where the target is checked out nowhere, a branch it declares for a member the
landing does not move, holding commits beyond the target's pin that no other
lock or remote holds, refuses as `pin` `unpinned`, naming
`rwv workweave create <T> --branch <T>`, which opens a workspace on the
target, and `rwv lock --commit` there. A receiving branch checked out outside
the target's workspace refuses as `checkout` `in another workspace`. From the primary, a target a workweave has checked out refuses as
`checkout` `in another workspace`.

**Member changes.** A landing changes the target's member entries and its
top-level `history` only where `--allow-member-change` names them: any field
of the entry of a member the target lists, its removal, or a `dependency` or
`reference` member's pin moved backward refuses as `target` `member changes`
until the member is named, and the top-level `history` until `projects/<p>` is.
A field is the feature's change where the feature's value differs from the
merge base's. Where the feature and the target have more than one merge base,
the bases are merged by their values first, as the VCS merges them, and a field
they set apart, which that merge cannot settle, is the feature's change
wherever the feature's value differs from the target's.
The refusal lists each changed field with the target's value and the
feature's, then the rebind onto each live weave branch whose entries match the
feature's, the setter that keeps the target's value here, and last the
consent, which says it changes the target. Adding a member is no change, and
the other top-level tables (`[integrations]`, `[workweave]`) land as content.
Each named change is reported, with the target's value and the landed one, at
the start and again on each `--continue`, and under `--json` in `reports` as
`entry-changed` or `entry-removed`. A named backward pin is reported `re-pinned`, and the lock commit
records each named re-pin by name. A name the landing changes nothing for
refuses as `inapplicable-flag`.

A landing stopped on a conflict judges again on `--continue`: `rwv.toml` as
the resolution leaves it, against the target's tip the landing read, under the
names it started with. A change none of them covers refuses as `target`
`member changes`, the op still stopped, offering a rerun with
`--allow-member-change <m>`, which adds the name, and `rwv abort`.

A `dependency` or `reference` member takes the feature's pin where the feature
changed it since the merge base, which the branch it sits on in the target must
reach (`pin` `not on declared branch`), as must the branch the feature declares
for one it adds; where the target changed it too, one
of the two pins must contain the other (`pin` `unmerged`).

**Receiving branches.** One that exists nowhere is created at the target's pin
(at the feature's, for a member the target does not pin), reported `created`.
Where the landing changes a member's declared branch, the new branch moves as a
branch no checkout holds, the commits the target's pin reaches that it lacks
are listed with the copy that ports them, and the target's workspace switches
to it. Such a member holding no new work takes the new branch's tip as its pin,
merging nothing; its branch here moves there, the tip it leaves kept in a
restore point. `rwv abort` deletes a branch the landing created where it still sits
where it was created and another branch reaches it.

**Dependents.** A weave branch whose record lands into the feature is a
dependent. A landing that composes by merge commits rewrites none of the
feature's branches, so it leaves every dependent as it stands. One that rebases
them judges each dependent before anything moves, as `rwv sync` does (`rwv
explain sync`):

- one checked out in a workspace that records what it took in, with no
  operation standing there, is left where it stands, whatever it holds, and
  reported: its own next `rwv sync` there carries its own commits onto the
  feature's new tip, or, under `--retire`, onto where the feature landed.
  `rwv sync --recurse` in the feature's workspace does that for every such
  workspace.
- one checked out nowhere is carried along, its commits beyond the feature's
  old tip replayed onto the new one (`carried '<dep>' along`); one that holds
  work of its own and lacks the feature's tip refuses as `target` `dependent
  lacks the tip`. One with a commit that jj holds in conflict stays where it
  is, reported with the command that settles the commit, and the others go.
- one checked out where it cannot be left refuses as `target` `dependent
  checked out elsewhere`, and one known here only as a remote's copy the
  feature's tip lacks as `target` `dependent on another machine`; a copy the
  tip already holds has landed, and is reported.

Each refusal prints its own choices: the dependent's own `rwv sync`, landing it
first, freeing its checkout, or opening one checked out nowhere.

**A target that moved.** The fast-forward compares each branch against what
was composed for it. A target or receiving branch that another verb moved
after the landing read it, or a checkout there switched to another branch,
stops the landing as `target` `moved mid-operation`, with its op record kept
and the refs it already moved left as moved. `rwv abort` restores every ref
the landing moved and leaves every other repo there where it stands; then
`rwv land` again judges the new tips. `rwv land --continue` refuses it, since the plan no longer describes
the landing.

## Refusals

| Axis | State | When |
|---|---|---|
| `edits` | `dirty` | for a repo it would rebase or fast-forward (tracked changes only); with `--retire`, for every checkout in the workweave |
| `edits` | `drift left in place` | for a checkout whose edits it judges, in either workspace |
| `edits` | `moved and edited` | for a checkout whose edits it judges |
| `edits` | `unresolved` | for a checkout whose edits it judges |
| `edits` | `set back` | for a checkout whose edits it judges |
| `edits` | `carry interrupted` | for a checkout whose edits it judges |
| `edits` | `submodule behind` | for a checkout whose edits it judges |
| `edits` | `submodule at another commit` | for a checkout whose edits it judges |
| `edits` | `mid-operation` | for a repo it would rebase or fast-forward; with `--retire`, for every checkout in the workweave, whatever its discard flags |
| `edits` | `commit mid-operation` | as it starts |
| `edits` | `replay differs` | when it first reads what the replay produced |
| `checkout` | `in another workspace` | for a receiving branch, or from the primary the target |
| `checkout` | `in a raw linked checkout` | for a receiving branch, or from the primary the target |
| `push-branch` | `diverged` | for the target or a receiving branch |
| `unparseable-project` | `malformed` | when the `rwv.lock` committed at the project tip it reads does not load, or the project's `rwv.lock` does not load after the project repo is replayed |
| `unparseable-project` | `at` | for the target, as the landing starts and at its `--continue` |
| `unparseable-project` | `mid-operation` | when it first reads what the merge or replay produced, and at its `--continue` while the resolved `rwv.toml` does not parse |
| `pin` | `unpinned` | in the target's workspace, or for a branch the target declares and nothing has checked out |
| `pin` | `none` | for a member of the workspace it runs in |
| `pin` | `off lineage` | for a repo it would move, and for one whose recorded take-in the target no longer holds |
| `pin` | `taken for one run` | for a repo it would move into its target, which holds no landing of the take's branch |
| `pin` | `not on declared branch` | for a receiving branch that does not reach the target's pin, a `dependency` or `reference` member's branch that does not reach the feature's pin, or a receiving branch that does not fast-forward to the pin of a member the feature adds and put back behind its checkout |
| `pin` | `unreachable` | for a pin of the target's lock, or its upstream's as last fetched, naming `rwv fetch` |
| `pin` | `backwards` | for a member of the workspace it runs in, before anything moves |
| `pin` | `unmerged` | for a `dependency` or `reference` member whose pin the feature and the target each changed, neither containing the other or one of them taken back, and for one whose pin the feature changed and the target removed, before anything moves |
| `target` | `no target` | since a declared branch lands nowhere |
| `target` | `unrecorded` | for the project repo's checked-out branch |
| `target` | `gone` | for the target its record names, before anything moves |
| `target` | `dependent lacks the tip` | where it would rebase this branch; nothing moves |
| `target` | `dependent checked out elsewhere` | where it would rebase this branch; nothing moves |
| `target` | `dependent on another machine` | where it would rebase this branch; nothing moves |
| `target` | `dependent moved mid-operation` | as a carry moves the dependents' branches |
| `target` | `record changed` | before anything moves, until the change is accepted or the old value restored |
| `target` | `mode changed` | where the target is used another way than the feature's record says, before anything moves, until the feature is rebound or the target's mode restored |
| `target` | `member changes` | where the landing would change the target's entries or top-level `history`, before anything moves, unless `--allow-member-change` names the repo: the member's path, or `projects/<p>` for the top-level `history`; and at its `--continue`, judging `rwv.toml` as the stop's resolution leaves it, unless the landing's start or the `--continue` names the repo |
| `target` | `moved mid-operation` | at the fast-forward, and at its `--continue`, since the plan no longer describes the landing |
| `history` | `contradicted` | with a `--history` differing from the setting the target records for a repo |
| `history` | `not fast-forward` | into a branch that records `ff-only` |
| `alignment` | `on branch` | for a member here, or in the target's workspace |
| `alignment` | `on branch with stray commits` | for a member here, or in the target's workspace |
| `alignment` | `detached` | for a member here, or in the target's workspace |
| `alignment` | `detached with unpushed commits` | for a member here, or in the target's workspace |
| `alignment` | `unaligned` | for a member of the target's workspace not on the branch the landing lands into |
| `alignment` | `project detached` | since it needs a checked-out branch |
| `protected` | `declared` | where carrying a dependent along would rewrite its member branch |
| `missing-lock-merge-driver` | `attribute absent` | before it writes anything, here and in the project checkout it composes onto |
| `missing-lock-merge-driver` | `config absent` | before it writes anything, here and in the project checkout it composes onto |
| `interrupted-checkout-write` | `create` | with `--retire`, for a checkout of the workweave |
| `interrupted-checkout-write` | `remove` | with `--retire`, for a checkout of the workweave |

A repo that needs more than a fast-forward, where the target records no `history`
for it and no `--history` gives one, refuses as `unmigrated` `history-unset`:
`rwv doctor --migrate` prints the `rwv branch set-history` line that records one.

At the retire, after the landing, `unrecognized-root-entries` stops it where
the workweave's root holds entries nothing declares disposable.

`missing-lock-merge-driver` refuses where
the project repo's lock merge driver is absent or was set up by an earlier
release, in this workspace or in the target's;
run `rwv doctor --fix` where the refusal names. A conflict while composing stops the landing
with its op record kept (`op-parked`): resolve it in the checkout named, then
`rwv land --continue`, or `rwv abort` to put every repo back at its starting state.

The project repo's `rwv.toml` stops a composition as it stops a sync (`rwv
explain sync`): regions in conflict are settled by `rwv land --continue --keep
yours` or `--keep incoming`; a text merge that differs from the merge of both
sides' values stops as `edits` `replay differs`, settled by `--keep text-merge`
or `--keep working`; and a merged text that does not parse stops as
`unparseable-project` `mid-operation` until an `rwv.toml` that parses is marked
resolved.

## Op record

Op-state is written to this workspace and the target's before anything moves.
The owner record (`.rwv-op`) here holds the landing's plan — the target, its tip
and each receiving branch's tip it composes onto, and this workspace's project
tip, and the tip of each member its lock was behind, read once before anything moved — and the current phase (replay → relock →
advance-target → retire); the target's workspace holds a lease (`.rwv-op-lease`)
pointing back here. A verb that hits a workspace an op holds refuses, naming
the op and its two exits: `rwv land --continue` from the owning workspace, or
`rwv abort`.

Landings into one target run one at a time. Before it reads the target's tips,
a landing claims the target, and it holds the claim for as long as its
operation stands: stopped on a conflict or a lost race, it still holds it. A
second landing into the target waits for that claim, then lands on the tips
the first one left. While the landing ahead stops making progress, waiting runs
out after a few seconds and refuses as `state-claim-held`, naming the landing
that holds the claim, the workspace it runs in, and its two exits there,
`rwv land --continue` and `rwv abort`. The claim and the lease on the target's
workspace are given up once the target's workspace has taken the landing, or
the operation ends, before `--retire` removes this workspace. A landing killed
before it released the claim leaves it to its operation, which `rwv land
--continue` resumes and `rwv abort` ends; a claim whose operation is no
longer recorded is taken over by the next landing.

`rwv abort` restores every ref a landing moved, at any phase. Stopped in its
retire, the landing has given up the target: abort, from this workspace, first
takes the claim and the target's workspace back, refusing while another
operation holds either, then restores. Typed in the target's workspace, or
in a workspace the landing moved a checkout in place in, `rwv abort` takes up only a landing whose retire is recorded as stopped; for any
other landing it refuses, printing `rwv -C <workspace> abort` to run from the
landing's own workspace. The target is restored
whole or not at all. Where any branch the landing moved there, in a checkout,
in place or as a ref, stands somewhere other than where the landing left it
(another landing built on it, a commit, a deletion), or is checked out where
abort may not move it, abort refuses before either side moves, naming each
and the commits on it since. `rwv abort --leave-target` then ends the landing
with its source restored and its target left as it stands; at the retire,
`rwv land --continue` finishes it instead.

A resume recorded at `advance-target` re-enters `relock` first, and says so:
relock is what makes the lock it lands agree with the tips it lands.

## Invocation

```
rwv land [--target <T>] [--allow-member-change <repo>]... [--taken-own <branch>]... [--history <linear|merge|ff-only>] [--retire] [--json] [-j <N>] [--project <name>]
rwv land --continue [--allow-member-change <repo>]... [--keep <yours|incoming|text-merge|working>]
                    [--json] [--project <name>]
```

- `--target <T>` — land into `T` instead of the record's target, for one run.
  What each repo landed is recorded, so once `T` lands in the record's target
  the next `rwv sync` carries only the work made since.
- `--allow-member-change <repo>` — let the landing change the target's entry
  for this member, or with `projects/<p>` its top-level `history`. Repeat per
  repo. With `--continue`, adds to the names the landing started with.
- `--taken-own <branch>` — what this feature took in of `<branch>` for one run,
  by `rwv sync --target <branch>`, or landed into it, by `rwv land --target
  <branch>`, is its own now, and lands as its work. Repeat
  per branch; one it neither took in nor landed into so, or has let go, is refused
  (`inapplicable-flag`). The op record keeps it for `--continue`, and `rwv
  abort` puts the take back.
- `--history` — how a repo holding work its receiving branch lacks lands, for
  this run, where the target records no `history` for it: `linear`, `merge`
  or `ff-only`. A value differing from a recorded one is refused. The
  target's own move is a fast-forward whatever the setting.
- `--retire` — once the landing is done, record each dependent as landing
  into the target, remove the workweave and apply the deletion rule to the
  feature's branches. Its dirt, untracked files included, is judged with every
  other refusal before anything moves. From the primary no workweave is
  removed; the deletion rule still applies to the landed feature's branches,
  and a feature the primary still has checked out stays, listed.
- `--json` — emit the envelope described under Output.
- `-j <N>` — run up to `N` per-repo steps in parallel. Default `1`.
- `--project <name>` — operate on this project instead of the active one.
- `--continue` — resume a landing a conflict stopped. Every parameter comes
  from the op record; `--project` asserts the recorded project and refuses
  another.
- `--keep <yours|incoming|text-merge|working>` — with `--continue`: how to
  settle the `rwv.toml` the stop left, marking it resolved; refused where it
  was edited since the stop. `yours` and `incoming` take that side's value in
  each region both sides changed; `text-merge` and `working` settle the stop
  that found a text merge differing from the merge of the values.
- `--take-as-finished` — with `--continue`: take the branch of each repo whose
  replay result its record cannot account for (`replay-unrecorded`) as the
  integration's result, as it stands. The relock pins it, and no pin is moved
  by a guess at which commit became which.
- `--allow-conflict-markers <path>` — with `--continue`: accept the
  conflict-marker lines a file marked resolved holds in this path of a repo, as
  a file that holds such lines on purpose does. Repeat per path. Without it, a
  file marked resolved that still holds a marker refuses the resume.
- `--abandon-interrupted` — with `--continue`: end each write the operation
  began that a kill or a failed step cut short and that can no longer be
  finished, because the checkout moved since. The checkout is left as it
  stands, what the write held is kept as a restore point (`rwv restore-point
  list`), and the operation goes on.
- `--discard-unrecognized` — with `--continue`, only at a retire stopped over
  entries of the workweave's root that nothing declares disposable: retire it
  and remove them, with no restore point, as `rwv workweave delete
  --discard-unrecognized` does. Anywhere else it is refused
  (`inapplicable-flag`).
- `--discard-unlanded` — with `--continue`, only at a retire stopped over a
  checkout whose detached HEAD holds commits no branch reaches: retire it
  anyway, keeping each such checkout's commits as a restore point first, and
  back up and delete a branch of the workweave that has not landed, as `rwv
  workweave delete --discard-unlanded` does. Anywhere else it is refused
  (`inapplicable-flag`). A clone that is its own store, its commits on a
  detached HEAD or a branch, is refused whatever the flags: move it out of the
  workweave.
- `--discard-unpublished` — with `--continue`, only at a retire stopped over
  what a repository nested in its checkouts holds that no remote is confirmed to
  have, edits included: retire it anyway, with no restore point of it, as `rwv workweave delete --discard-unpublished` does.
  Anywhere else it is refused (`inapplicable-flag`).

Run `rwv land --help` for the full clap surface.

## Output

Default text output reports each phase with one line per repo, and a line for
each dependent the landing carried along, left where it stands, found landed
or, under `--retire`, recorded as landing into the target. Once the target
has advanced, it also prints one line for each other branch whose record lands
into the branch that landed and that holds commits it lacks: its name, how many
commits, and in which repos, and that they are not in what was landed. It is a
note and the exit status is unchanged, since such a branch is sometimes kept on
purpose; a repo whose commits could not be counted is named in that branch's
line. The branches are counted as they stand then, so under `--retire` this is
said before each is recorded onto the target. A landing run
in a workweave without `--retire` ends with one line naming the workweave that
remains, where it is, and the two ways it ends: `rwv workweave delete <name>`,
or landing with `--retire`.

Under `--json`, output is the pretty-printed envelope, whatever `-j` is:

```
{
  "$schema": "<url>",
  "source_workweave": "...",
  "target": "...",
  "retired": false,
  "outcomes": [ { "kind": "...", "path": "...", "absolute_path": "...", ... }, ... ],
  "placements": [ { "path": "...", "absolute_path": "...", "files": { ... } }, ... ],
  "members": [ { "kind": "...", "path": "...", "absolute_path": "...", ... }, ... ],
  "renamed": [ { "path": "...", "renamed": [ { "kind": "...", "path": "...", "message": "...", ... } ] }, ... ],
  "complete": true,
  "refused": [],
  "project_repo_advance": { "from_sha": "...", "to_sha": "..." },
  "left_behind": [ { "path": "...", "was": "...", "now": "...", "commits": [ ... ], "choices": [ ... ] }, ... ],
  "unlanded_dependents": [ { "branch": "...", "repos": [ { "path": "...", "commits": 2 }, ... ], "unread": [ { "path": "...", "reason": "..." }, ... ] }, ... ],
  "reports": [ { "kind": "...", "path": "...", ... }, ... ]
}
```

A merge can go through where one side renamed a file and the other renamed it to
another name (`two-ways`: both are there), deleted it (`deleted`: it is there
under its new name), or added a file to a directory the first one moved
(`left-behind`: it is still in the old place). The landing prints one line for each
such file, saying what each side did and what is there, and `renamed` lists them
by repo, `(project)` for the project repo, each with that line as its `message`.
A resumed landing tells the ones its earlier runs placed as well, until its
retire lets go of the op's records.

`outcomes` holds one record per composed repo, sorted by repo path. Each
fast-forward that moved a branch is reported as its repo's `step3_advance`, or
as `project_repo_advance` for the project repo. `target` is the workspace that
has the target checked out, null where it landed as refs. `complete` is true once every phase ran and
op-state is cleared. `left_behind` holds, for each member whose declared
branch the landing changes, the commits the target's pin reaches that the new
branch lacks, newest first, with the copy that ports them; the text output
prints the same list. `--continue --json` emits the same envelope with a
`resumed` field naming the phase the stopped landing had reached; a value past
`replay` leaves `outcomes` empty. A resumed landing lists `left_behind` again,
in text and under `--json`. `reports` holds each move the landing reported as
it made it: a receiving branch it `created`; a member that `followed`; a range
`merged` by a merge commit under a rebasing setting; a branch `rebased`, and a
dependent's branch `carried` along, each with the tip it `was` and the
`restore_point` holding it; a pin `remapped` where a replayed project commit
pinned a commit the rebase dropped; a checkout `relocked`, recorded in place of
the pin the source's lock committed; a `re-pinned` member; a checkout
`refreshed` where something outside it moved its branch forward; and
`taken-in`, the target's upstream it took in (`from`, `to`, the upstream's
`commits`, each pin it changed in `pins` with `backward`, and each entry in
`member_changes`); a resumed landing reports them again.

`members` lists the member checkouts a dropped entry pruned (`pruned`) or could
not prune (`prune-refused`). A `prune-refused` record carries `refused`, each
state the checkout was judged in that refused the removal, with that state's
choices, or the `refusal` token when the removal was refused on a condition, and
the full `message`. Its checkout is left on disk with no manifest naming it: the
landing still completes and clears its op record, then exits 1, so `rwv abort`
does not apply; `rwv member remove <path> --delete` removes it once nothing the
refusal named stands.

Schema:

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.2/docs/reference/schemas/land.json (`rwv explain land --schema` prints it in full)

## Exit codes

- `0` — the landing completed; the target is at this workspace's tip.
- `3` — the landing completed and the workweave was retired, and the deletion
  rule kept at least one of its branches. `survivors` lists each with its
  `repo`, `branch`, `reason` and `detail`.
- `1` — the landing completed with a member checkout it could not prune
  (`prune-refused` under `members`).
- non-zero — a refusal, or a phase stopped with its op record kept.

## Examples

Land this workweave's feature into its target:

```
rwv land
```

Land, and remove the workweave in one step:

```
rwv land --retire
```

Land a feature that moves `lib` onto another declared branch:

```
rwv land --allow-member-change github/o/lib
```

Land into another branch for one run:

```
rwv land --target stable
```

Resume after resolving a conflict:

```
rwv land --continue
```

Put everything back after a stopped landing:

```
rwv abort
```

The landing writes no relock commit of the source's own. Where an `owned` or `fork` member's checkout is ahead of the pin the source's lock commits and holds commits the target's pin lacks, it prints
`<member>: lock behind the checkout by <count> — the landing records <tip> in place of the pin <pin>`, the count spelled `1 commit` or `3 commits`,
and the one project commit it lands records that tip; the refusals and the member changes it reports are judged against that tip too. A checkout the target's pin already reaches brings nothing to land, so its pin lands as the source committed it: a pin put back by `rwv member pin` lands as named. For an `owned` or `fork` member the source adds, a pin put back by `rwv member pin <m> <rev> --commit` lands as named where the source's commits had pinned the checkout's commit, or one that contains it, before that; its receiving branch fast-forwards to the pin, and one that does not refuses as `pin` `not on declared branch`. Commits there the source's lock never pinned are recorded with what they are built on, wherever else they are held. A `dependency` or `reference` member's pin lands as committed whatever its checkout holds, since it moves only by name; `rwv status` reports that checkout as `pin` `ahead`. That commit, where it is not a merge commit, reads:

```
lock: relock for the landing of <feature>
```
