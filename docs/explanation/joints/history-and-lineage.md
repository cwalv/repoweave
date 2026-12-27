# History and lineage

Two questions decide how work moves between weave branches, and rwv answers
neither from habit. How does a branch accept work, by fast-forward, by rebase or by
merge? And is the work being moved built on the line the receiving branch
descends from, or on one it has left? The first is a setting the target records.
The second is a rule that reads commits.

## The history setting

How a target accepts work is its own `history` setting, a key in its `rwv.toml`: at
the top level for the project branch and every member without its own, and in a
member's entry for that member. `rwv branch set-history` writes it. Nothing is the
default and no role implies one: a repo that needs more than a fast-forward, where
the target records nothing, refuses as `history` `unset`, naming the setter and
`--history <h>`. `--history` supplies a value for one run only where the target
records none; one that differs from a recorded setting is refused (`history`
`contradicted`).

The setting is content of the branch, so a feature cut from a target starts with the
target's. The same setting governs both directions, so a feature takes its target in
the way the target will take the feature:

| Setting | `rwv sync`: taking the target's work in | `rwv land`: landing into the target |
|---|---|---|
| `linear` | fast-forward; else rebase the feature's branch onto the merge source | fast-forward; else rebase the source's branch onto the receiving branch, then fast-forward it |
| `merge` | fast-forward; else merge the merge source in, the feature's branch as first parent | fast-forward where the receiving tip is on the feature's first-parent chain; else a merge commit, the receiving tip as first parent |
| `ff-only` | as `linear` | fast-forward; else refused (`history` `not fast-forward`), naming `rwv sync` |

`ff-only` differs from `linear` only at landing. A landing under it never rewrites the
source; the rebase happens at `sync`, where the result can be built and tested, and
the landing then only fast-forwards. This is the fast-forward merge method some
forges offer: the request is rebased onto the target, then the target
fast-forwards. A feature rebased at `sync` under `ff-only` is treated as under a
linear setting.

Reconciling a branch with its own upstream is a separate question the setting does
not govern: that is `--merge-upstream` and `--reset-to-upstream` on `rwv pull` and
`rwv update --remote`.

Projects that share a member and record different settings for it are reported by
`rwv doctor` as `history-disagreement`, as `role-disagreement` reports roles. Each
project's landings follow its own setting.

## Between published branches

Work moving between published branches moves by merge, whatever the setting. A
`--from` always merges. A range holding a merge commit is never rebased: a rebase
would flatten the second parent through which another lineage's work entered, so
under a rebasing setting `sync` and landing integrate such a range by a merge commit
instead, reported `merged`. A merge naming a branch other than the record's target
is always a merge commit, never a fast-forward, with this branch as first parent. A
feature that took its target in by a merge holds the receiving tip only through that
merge's second parent, so landing it under `linear` or `merge` makes a merge commit
whose first parent is the receiving tip, and the target keeps its own first-parent
chain.

## Rebasing, and what it keeps

A rebase is the VCS's own, from the merge base and never from an older commit. Before it
rewrites a branch, rwv keeps the branch's tip as a `rebased` restore point, which lasts as
follows. The restore point of a branch that was never published goes when the operation
completes, since the rebased commits then hold its work; where carrying a dependent
along drops one of its commits, the restore point stays, since no rebased commit holds that
work. Where a commit was left out at a stop, its conflict resolved by dropping it, a plain
restore point of the tip is kept that outlives the operation and the branch, and the operation
names the commit, the restore point and the command that brings the commit back. The same is
done where `rwv sync` carries a branch's own commits past a base its target no longer holds,
for each commit below that base the target holds in no form: neither the same change, nor a
commit of the same author, time and subject. The restore point of a published branch stays until it is republished: its push then
shows diverged, and `rwv sync` and `rwv push` print `rwv push --overwrite <repo>`,
leased to the tip the restore point holds, as the way to republish it. Once that push lands,
the restore point goes. A machine that did not make the rebase sees only the ordinary choices
for a diverged branch.

A rebase refuses a branch some weave branch declares and a declared-mode project
branch (`protected`): rwv never rewrites a line other work lands into. A rebased
project branch replays its commits with each pin mapped through the member rebases,
as the VCS reports which old commit became which, including for a rebase the operator
finished with the VCS's own continue; pins outside the rebased ranges are kept; then
the lock is recorded. A replayed commit left changing nothing is dropped, as the
rebase drops one. The replay reads the attribute line the tree it replays onto
commits: `rwv land` refuses `missing-lock-merge-driver` for the source's project
checkout as well as for the workspace it writes, and `rwv doctor --fix` run where the
refusal names migrates it.

### Stacks

A branch other features land into has dependents, found by their records. A rebase of
the branch carries each dependent along, parents before their own dependents,
whatever shape the tree of records takes: each dependent's commits beyond the
branch's old tip are replayed onto its new tip, in the checkout the rebase ran in,
after a `rebased` restore point, and a carried dependent's project branch is replayed after
its members so its pins follow them. Every dependent's branch moves only once all of
them have replayed. A conflict in one stops the operation there, no dependent moved:
resolve it and `--continue`, or `rwv abort`. A resumed operation never carries again a
dependent it has already moved: commits the branch gains afterwards reach that
dependent at its own next `rwv sync`.

What the rebase does to each dependent depends on where its branch is:

| Dependent | What happens |
|---|---|
| checked out nowhere, holding the branch's old tip or nothing of its own | carried along, as above; one holding nothing of its own lands on the new tip |
| checked out in a workspace that records what it took in, no operation standing there | left where it stands, clean or dirty, and reported with the number of commits it holds of its own; nothing in that workspace moves |
| checked out nowhere, with work of its own, lacking the old tip | refused: `target` `dependent lacks the tip` |
| checked out where it cannot be left: outside a workspace, in one where an operation stands, or in one that records no commit it took in for a repo the rebase moves | refused: `target` `dependent checked out elsewhere`, or `dependent lacks the tip` where it lacks it |
| known here only from another machine's publish, holding commits the old tip lacks | refused: `target` `dependent on another machine` |

A dependent is never stranded on the old commits by being left. Its workspace
records the commit of each repo it last took in from the branch (where it was
made, at each sync, and at each landing of it), and what it holds beyond that is
its own work. Its next `rwv sync` moves a repo holding nothing beyond it onto the
branch's new tip, after a restore point, and replays only what lies beyond it
in the others; its `rwv land` before then refuses as `pin` `off lineage`,
offering `rwv sync`. `rwv sync --recurse` in the branch's workspace brings every
left dependent up, depth first.

Each refusal prints what the rebase would leave the dependent built on, and its
own choices, run in the dependent's workspace: its own `rwv sync`, which records
what it took in so the rebase then leaves it; landing it first, so its work is
rewritten with the branch; freeing its checkout, so the rebase carries it; or,
for one checked out nowhere, opening it in a workweave. A sync that takes in a
branch other than its record's target for one run (`--target <T>`) also offers
`rwv sync --from <T>`: a merge rewrites nothing, so no dependent stands in its
way. A rerun after any choice
shows the state that remains; nothing is printed as a sequence. A dependent known
only from another machine's publish whose every published copy the branch's old
tip already holds has landed: nothing is carried, and the operation reports it.
A `merge` setting never rewrites the branch, so its dependents never block it.

Moving a dependent's record to another target is not one of the choices: a
record moves no commit. `rwv branch set-mode` refuses it (`target` `holds
unlanded work`) where the dependent holds commits of the feature it lands into
that the feature has not landed and the new target lacks, since that feature's
landing rebases them and would leave the dependent on the old copies. Once the
feature has landed them, the change runs.

## The lineage rule

A member's work has a **base**: the newest commit of its first-parent chain that some
lock in the target's history pins (a pin this clone lacks is skipped). A landing, a
`sync` from the target, and `--merge-upstream` on a feature's member move the member
only when the receiving branch contains that base. Otherwise the work was built on a
line the receiving branch has left, a declared-branch change or a rewritten branch,
and integrating it would carry that line along. Where `rwv sync` replays the member,
the base marks exactly where the member's own work begins: every commit beyond it is
one no lock of the target's history ever pinned. A workspace also records, per member,
the commit it last took in from the branch it lands on (where it was made from its
parent, then at each sync); where that commit is no longer on the branch, it is the
base, which still bounds the member's own work where the branch's lock history was
rewritten along with it. So the sync carries those commits,
and only those, onto the receiving branch's tip, as a replay a conflict stops and
`rwv abort` undoes. It needs no flag: the alternative is a refusal, and the record
leaves one reading of which commits are the member's own. Elsewhere (a landing, a
merge, a follow, `--merge-upstream`) the verb refuses before anything moves
(`pin` `off lineage`), listing the base and the branch. For work squashed, rebase-merged or built on another lineage the choice is `rwv sync --reset-to-target <m>`, which resets the member to the target's, keeping a restore point; for a deliberate change of declared branch it is `rwv member set-branch <m> <b>`, in a workspace with that branch checked out. For `--merge-upstream`, `rwv update --remote --reset-to-upstream <repo>` or `rwv pull --reset-to-upstream` takes the upstream's, keeping yours in a restore point, and the commit can be published under a name of your choosing instead. Where commits on the receiving branch carry the same changes as the member's, the
state adds the fact `patch-equivalent`, naming them. The rule reads commits only, so
every machine computes one answer.

### Why it holds

rwv's merges and the VCS's keep their first parent, a merge naming another branch is
never a fast-forward, and a rebase replays onto the receiving side. So no `sync` and no
other machine's merge moves a base; a reset to the target moves it, and only by name.
A feature cut from the target starts at the target's pin, so its base is that pin or
newer, which the receiving branch holds. Another lineage's work (a bump, `--from`, a
merge-back) enters as a second parent and passes. The rule fires where a lineage
changed: a declared-branch change, a raw merge carrying entries, work built on pins a
held line lacks, a fast-forward onto another lineage, a rewritten declared branch.

### Pins this clone lacks

The rule reads commits, so its answer depends on the clone in one case: a pin of the
target's history that this clone lacks. A lacked pin can only make the base newer, and
so turn a pass into a refusal. Neither `rwv sync` nor `rwv land` contacts a remote:
each judges on the pins this clone holds, and a pin it lacks does not decide the
base. After `rwv fetch`, a colleague's commit published on a branch is judged as if it
had always been here. Neither verb refuses for a lacked pin. Each reports one, once per run, as `history pin absent`, naming the pin and the lock commit
that holds it, where that lock commit is one the source's project branch does not
reach (a lock written since the two branches parted). An older one is not reported, so
no pin is reported for ever.

What stays outside the rule is a landing made on a clone that lacks a pin that would
have refused the work. The landing then brings back commits the target
dropped, as merging them would in single-repo git, which checks nothing for a
submodule commit that has gone. `rwv fetch` and a rerun catch it wherever a branch or
tag of the member's remotes still holds the pin.

## The lock across a merge

A merge of the project branch merges members first, then the project, in this order:
the project merge is computed as a tree; the member set is read from that tree; the
members merge; a workweave's checkouts the result drops are pruned once all members have
merged, and the primary's clones stay; the
project commit is written last, with rwv's relock, which records each merged member. A
member the target's lock adds starts at the target's pin; one the feature added keeps
the feature's; one the merged `rwv.toml` drops leaves.

Where no member merge ran (a raw merge, a `dependency` or `reference` member, a member
only one side changed), pins merge three ways per member against the merge base's
lock: a side that changed the pin wins; both changing it alike keeps that pin; both
moving it on under one declared branch keeps the pin containing the other; the two
sides declaring the member differently keep the pin of the side whose declared branch
the merge keeps, listing the commits the other side's pin added that the kept branch
lacks.

A `dependency` or `reference` member is what its pin says, so where taking either side
would undo what the other decided, the merge asks:

- one side took the pin back, to a commit the merge base's pin contains, and the other
  moved it;
- one side removed the member, and the other moved its pin;
- neither pin contains the other, or the clone lacks a commit it takes to tell.

An upstream that was rewritten took nothing back: neither pin is one the merge base's
contains, and containment settles them.

`rwv land`, `rwv sync` and `rwv pull --merge-upstream` ask before anything moves, as
`pin` `unmerged`. Pins of which neither contains the other are the exception at the
pull: it keeps the first parent's, prints both, and `rwv push` refuses until a commit
holds both. The lock merge driver applies the same rule in merges rwv does not make,
reading both sides' `rwv.toml` at the commits being merged, and leaves `rwv.lock`
conflicted. A rebase you run with git asks at each commit where both sides changed a pin.

A member the other side removed is asked about by all of them. One your own side removed
stays removed at a sync and a pull, which go on, and `rwv land` asks about the removal
itself, as `target` `member changes`; the lock merge driver leaves that conflict too.

`rwv member pin <m> <rev> --commit` at the other side's pin answers with that pin. To
keep yours, take the other side in at its pin, then pin yours again: it is then your
side's change alone, and nothing asks about it again.

An `owned` or `fork` member is what its branch holds, and taking its pin back takes
nothing off the branch. Nothing is asked: the pin containing the other is kept, and
where that holds again what a side took its pin back from, land, sync and pull say so
and print the commands that take the change itself back, a commit that undoes it and
`rwv lock --commit`.

## Related

- [Landing](./landing.md): the history setting and the lineage rule at `rwv land`.
- [Sync semantics](./sync-semantics.md): taking a target's work in.
- [Records and modes](./branch-records.md): the target and `as` the setting applies to.
- [`rwv branch set-history`](../../reference/cli.md#rwv-branch-set-history-linearmergeff-only--unset---repo-path---json---project-name) and the `history` and `pin` kinds in [Refusals](../../reference/refusals.md).
