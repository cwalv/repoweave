# Removing a store

> **Implementation, not interface.** Nothing in this document is a stable
> surface: the structures described here may change without notice, and
> operating on them directly — with shell tools, file edits, or git commands
> against rwv-managed state — is not supported. Operations on or between
> workweaves go through rwv verbs. If you need an operation no verb provides,
> that is a UX gap: file it rather than working around it at the file level.

When a verb removes a checkout, it may remove an object store with it: the
primary's clone of a member is the store every workweave's checkout is linked
into, and a checkout can hold stores nested inside it (git: submodule clones, and any repository somebody made in its files).
Everything such a store holds that no remote has is gone once it is removed.
This page is the contract for the judgment that stands in front of every removal: of
one member, and of a whole workweave.

## One judge

Every removal asks `whose::judge` about everything that goes at once. A plan
(`Removal`, `src/whose/removal.rs`) lists what goes, `Removal::facts` reads what the judge
is to know about each, and the caller says and carries out the verdicts:

| Plan | Verb | Carried out by |
|---|---|---|
| `Removal::planned` | `rwv workweave delete`, `rwv land --retire` | `src/workweave/removal.rs` |
| `Removal::of_member`, `Leaving::MemberDeleted` | `rwv member remove --delete` | `src/member_removal.rs` |
| `Removal::of_member`, `Leaving::MemberDropped` | a sync, landing or pull in a workweave whose new entries drop the member (`sync::prune_dropped_repo`) | `src/member_removal.rs` |

`Leaving` decides what holds: the person who deletes a workweave says that all of it goes,
so its ignored files and hooks go, named, and flags let the rest go. For one member
nothing is let go, so all that is only there holds it.

What is read of a repository, and of each inside it at any depth, is in `git::untouched`:

- A store that only ever fetched, and has no remote on this machine, is asked about its
  files alone, with no network. It holds refs only of branches and remote-tracking
  branches, and a record of where its checkout stood that reaches back to its first entry
  and names only clones, checkouts and resets to commits its remote-tracking branches
  reach, none of those written by a push. A commit, amend, merge, rebase, pull,
  cherry-pick or patch counts as made in it.
- Of any other, the commits are first read here. Those no remote-tracking branch settles
  are asked for of the store's own remotes, then of the remotes of each other store that
  goes and has the commit too, all under one deadline (`CLONES_ANSWER_WITHIN`), with no
  prompt. A remote that answers with branches whose commits are not here has them brought
  (`StoreOps::bring_commits`): objects alone, no ref, tag or record of a fetch. No ref is
  moved or pruned. Under `--discard-unpublished` no remote elsewhere is asked, and its
  remote-tracking branches answer (`Holders::at_remote`).
- `StoreOps::fetched_from` says where a remote would be fetched from. For a directory of
  this machine `vcs::RemotesLeft` looks at the store that opens there, not at the path.
  Such a remote counts only where that store, and each it borrows objects from, is outside
  all the removal takes.
- What does not read is `Unknown`, which no flag lets go.

## What the engine lists

`NestedCheckouts::removed_with`, reached through the store's `StoreOps::nested`,
lists every store nested in a checkout at any depth, checked out or not: each gitlink of the index whose path holds a repository,
whether or not the submodule file describes it, each other repository in the
checkout's files (`src/git/nested.rs` walks them, ignored directories included, and
leaves out a bare one the checkout tracks as files of its own), then each repository under
the checkout's `modules` directory and each found store's, and where the checkout is
its own store, each linked worktree's. Each is listed with what of it goes (`NestedGoes`): the store; the store, holding
only what it fetched; the working tree alone, for a linked worktree and a checkout whose
store lies outside, whose edits and detached HEAD are asked for; or nothing readable, with
git's reason. Git reads past a repository it cannot read to the one around it, so an answer
counts only where git's root is the directory asked about. A clone jj made without `.git`
beside its files is listed by its store below `.jj`, with the files no commit under
`refs/jj/keep/` holds as they stand: jj takes edits in only when it next runs. That is read
through a scratch index and object directory, and jj is not run. A store whose backend makes no nested checkouts has none to list.

### The engine's own refusal

`LinkedCheckouts::remove_checkout` asks the same of every store `removed_with` lists,
through `vcs::refuse_over_nested`, and refuses `Why::HoldsNested` before it writes
anything. It asks no remote, so it judges against the remotes as last fetched, and a
rollback, an abort or a prune that judged nothing keeps the checkout and names the
repository. A verb that judged first hands what it read, `NestedHolds` for each store as
last fetched, to `remove_checkout_letting_go`: all of it is by then answered for by a remote
or consented to. What the engine reads that is not in it, a ref elsewhere, an edited file with
another size or time, a repository made since, refuses. git's removal marker names each
judged store with what its refs named, and when it was judged, so finishing a removal a
kill cut short refuses only over what is newer. The verb that finishes it judges what
stands first, and hands that to `recover_letting_go` the same way. The removal of a
member's own clone (`member_removal::Judged::take`) calls `refuse_over_nested` itself, and
reads again the clone's files, ignored and hidden ones too, its refs, its logs and what a
person set up in it (`sync::JudgedTree`). Only what an enabled integration's tool writes
may change in between: the tools run after the judging.

The walk reads each directory of the checkout once, `target` and `node_modules`
included, which the removal goes on to read again to delete it.

## One member

`member_removal::judged` runs before the list is written, so that the clone is read as the
person left it; `member remove` then writes and commits the list, and only then takes the
clone, or names what holds it (`Judged::holds`) and ends with exit status 3. What changed
in between, or is refused by the engine before its first write, stays the same way
(`Taken::Stays`); a removal that began and failed is an error. In the primary
the plan is a store that goes (`StoreDeed::Goes`), in a workweave a checkout.

A dropped member is judged after every member has merged, so an aborted operation takes
nothing. Its checkout that stays is `MemberOutput::PruneRefused`, with the exit status 3 for
the operation, or with 1 where its removal failed (`left_clone::end_over`); a `--continue`
that comes in past replay settles it again. With `land --retire` only the delete speaks of
it.

A store goes only by a verb that names it, so `prune_dropped_repo` leaves the primary's
clone and returns `MemberOutput::Left` with what `LeftClone::of` (`src/left_clone.rs`) read:
the other projects that list the member, or else what holds the clone, by the same judge,
against its remotes as last fetched. Those say nothing of a remote's tags, so none of the
clone's is told of, and what was judged so is no license to take it: `holds_as_fetched`
returns the lines alone.

## A whole workweave

`Removal::planned` lists each checkout, whatever stands in its place, the records its clone
keeps, the entries at the root, the branches and their settings. `workweave::removal` turns
the verdicts into one of three ends: `settle` refuses with all that is held, having written
nothing; what is `Keep` is kept as a restore point; what is `Named` is said once it has gone.

- After remotes were asked, the entries of the root are read and judged again: they are the
  one thing the engine does not look at itself.
- The engine's own refusal stands behind it for every linked checkout, with what was judged
  handed to `remove_checkout_letting_go`; for a full clone in one's place, which goes with
  the directory, the delete asks it (`refuse_full_clone_since`).

A landing asks before it moves anything (`judge_before_landing`), refuses what a person has
to settle in a checkout first, and names what will leave the workweave standing. When it is
done it asks again; a workweave that is held then is left, the operation ends, and the
exit status is 3.

## Pins

- `tests/weave/workweave_submodule_test.rs` and
  `tests/scenario/scenario_harness_test/scenarios.rs` hold the refusals of an
  unconfirmed remote and of held items, each as a literal
  `RefusalKind::RemotesUnconfirmed` or `DroppedRepoHasUniqueCommits`.
- `tests/scenario/what_a_removal_takes_test.rs` and
  `tests/scenario/what_a_member_remove_takes_test.rs` hold what each thing that can stand
  in a workweave or a clone does to a removal.
- `tests/sync/sync_prune_direction_test.rs` holds that each verb that drops a
  member leaves the primary's clone, and that the line it prints deletes it.
- `DiscardUnpublishedConsent` is minted only from the flag
  (`src/cli/consent.rs`).
