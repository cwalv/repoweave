# The re-pin record

> **Implementation, not interface.** Nothing in this document is a stable
> surface: the structures described here may change without notice, and
> operating on them directly — with shell tools, file edits, or git commands
> against rwv-managed state — is not supported. Operations on or between
> workweaves go through rwv verbs. If you need an operation no verb provides,
> that is a UX gap: file it rather than working around it at the file level.

`pin` `waived` lets a merge that left a member's pins unmerged through a push
only where a lock in the range re-pinned that member backward **by name**. By
name is a fact about the verb that wrote the lock, and history does not hold
it unless rwv writes it down. Nothing is inferred from the shape of history: a
raw merge whose lock conflict was settled with the other side's lock looks,
pin for pin, like a backward re-pin, and named nothing.

## The format

One `Rwv-Repin` annotation per member whose pin the commit moves:

```
Rwv-Repin: "<member>" <old> <new> <verb>
```

- `<member>` is the member path as a JSON string literal, so a path holding
  `/`, spaces or quotes reads back whole, and the value is one line whatever
  the path holds.
- `<old>` is the full commit id one of the commit's parents' locks pinned (the
  first parent's for a verb that names members; the checkout's side for a
  rebase record), or `none` where it pinned nothing (a first pin is a forward
  re-pin from absent).
- `<new>` is the full commit id the commit's own lock pins.
- `<verb>` is the rest of the line: the verb as the operator ran it
  (`member pin`, `member set-branch`, `branch create`, `workweave create`,
  `lock --commit`, `update --remote`), `rebase` for a record of a rebase
  rwv made or of a branch a person rewrote, or `unknown` where nobody could say who set the pin
  (`repin::NOBODY_CAN_SAY`).

A commit carries several when its verb names several members. The record is
written for a forward re-pin as for a backward one: D13's Terms define by
name as "a re-pin of a member named by" a verb, either direction, and only
`pin` `waived` restricts itself to the backward ones. A member whose pin does
not change gets none.

## The seam

`CheckoutOps::commit` (a `CommitWhat`) and `StoreOps::write_commit` (a
`NewCommit`) take `&[Annotation]`, key/value pairs the commit records beside
its message, and a commit's `CommitInfo`
from `History::commits` carries the annotations it records, read by key with
`CommitInfo::annotation_values`. Git spells an annotation as a trailer
appended in a paragraph of its own, and reads them back with
`%(trailers:only,unfold)`.

## One writer

Every commit of a lock change goes through `src/repin.rs`: `repin::commit`
commits named paths; `src/views.rs`'s commit of a
file core wrote takes its notes from `repin::lock_notes`; and the conclusion
of a merge or copy core composed (`CommitWhat::Composed`, through
`src/take_in.rs`) takes them from `repin::merge_notes`
(`tests/source/repin_writers_test.rs` pins each route). Each takes the lock
being committed and a `Naming`:

- `Naming::Unnamed` for every relock, rwv's own merges, first pins, and the
  setters that move no pin;
- `Naming::Each`, a word per member: the verb that names it, or what
  `Naming::of_those_left` says of a pin the commit takes in.

A pin that was in the lock before the verb, and that the commit takes in, is
recorded from what `judge` said of it before the verb's first write
(`Pins::each`, `Naming::of_those_left`): `member pin` for a person's, `unknown`
where nobody can say, nothing for one of rwv's. Nothing outside `src/whose`
reads the notes in the ledger to decide it
(`tests/source/own_texts_reader_test.rs`).

The record is derived, never handed in: for each named member, the pin the
first parent's lock holds against the pin the committed lock holds. A caller
cannot write a record that disagrees with its own lock change.

Callers reach it through `lock::commit_project_lock` (a `PendingLockCommit` takes its naming with
`by_name`), and `manifest_commit::commit` (`MemberCommit.naming`). A verb
whose by-name re-pin is a step inside its own merge passes its naming to
`repin::merge_notes`.

A member that `rwv land` or `rwv sync` rebased is the one record not derived
from a `Naming`: `remap::rebase_jumps` reads the op's journaled rebases, and
where the replay record maps the pin the checkout's side held to the pin the
commit records, or to a commit on that pin's first-parent chain, the
commit records `<that pin> <the new pin> rebase`. The landing's project commit
(merge or relock), `rwv sync`'s project merge (`ProjectMerge::rebases`) and
its relock pass these as extra annotations. So does it record each member of
`take_in.relocked` that left its pin sideways, whose rewritten branch the lock
follows (`pins::Following`); `rwv lock` names those in its `Naming`. Without a replay record nothing is
written: `remap::member_replays` refuses before the commit.

A project commit a replay copies (`remap::remap_project`, behind a linear
landing, `rwv sync` under a linear setting and a stack carry) keeps its
message, and its records are rewritten through the same member images its
lock's pins go through (`repin::copy_with_lock`, which writes the copy with `StoreOps::write_commit`
and replacement annotations), so a copied record still names the pins its copy and
the copy's parent hold. A record the images leave moving nothing is dropped,
and so is one whose old pin the copy's parent does not hold: where the target
moved the member under the first replayed commit, the copy's parent pins the
target's commit, and no reader trusts a record whose old pin no parent holds.

Every file that calls `lock::report_backward_repin` also builds a by-name
commit (`tests/source/repin_writers_test.rs`): a verb that reports a pin moved
backward by name names the member in its commit.

## The reader

`unmerged::analyze` walks the pushed range from each merge forward. A commit
waives the merge for a member when it records a re-pin of that member whose
`<old>` and `<new>` are the pins one of its parents' locks and its own lock
hold, `<old>` does not reach `<new>`, and `<new>` reaches no pin the merge
left unmerged. The merge's own commit is read like any other. A record
whose verb is `unknown` names nobody and is passed over. A record whose
pins disagree with the lock change waives nothing and is listed under
`pin` `unmerged`; a value that does not parse is ignored.

## The landing's reader

`repin::moved_off` lists the pins `rwv member pin` moved a member off, one
after another, to reach the pin the feature commits, from the records of the
commits the feature holds beyond the target. For an `owned` or `fork` member
the target does not pin, a checkout one of those pins reaches was locked and
then put back, so `land` keeps the committed pin; any other checkout ahead of
its pin is work the lock never held, and `land` records it. A record another
verb wrote does not count: `rwv member set-branch` names a branch, not the pin
it moves to.

## The lineage reader

`lineage::PinHistory::of` reads one lock per commit `rev-list --full-history
-- rwv.lock` lists, and `lineage::judge` decides the base from the pins this
clone holds; a pin it lacks decides nothing, and no verb fetches for it.
Neither `rwv sync` nor `rwv land` fetches.

`PinHistory::considered` picks the lacked pins a verb reports as `history pin
absent`: those a lock commit the source's project branch does not reach holds
(`rev-list --not <source>`, which covers every merge base of a criss-cross at
once). The lineage rule reads no re-pin record. A lacked pin can change the
verdict only by making the base newer, which needs the work's first-parent
chain to carry a commit the pin contains and no held pin of the target's
history does. Where the pin's lock commit is common history, that commit
reached the work only by a carry-in: a reset, fast-forward or re-pin onto
commits the target pinned and moved off before the branches parted, or a hand
merge of the project branches.

What this does not cover, on a clone that lacks the pin:

- A considered pin the clone lacks: the sync or landing passes with the note
  where a clone holding the pin refuses `pin` `off lineage`.
- A carry-in onto an older pin the clone lacks: the sync or landing passes
  with no note.

After `rwv fetch`, a rerun refuses both wherever a branch or tag of a remote
still holds the pin. Each lands work built on
commits the target dropped, and brings them back, as merging them does in
single-repo git.

`rwv push` reads the records of the pushed range once per push, and leaves out
of `pin held by no branch` a pin no backup holds that is the old pin of a
record of the range for the member that names somebody, or that such an old
pin contains.
