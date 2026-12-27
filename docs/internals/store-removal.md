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
This page is the contract for the judgment that stands in front of the
removal of one checkout, in `src/sync.rs` (`plan_checkout_removal`,
`RemovalRun::judged`) and its callers, and says at its end how a whole
workweave's removal is judged.

## What the judgment asks

The one question is `vcs::reach::held_by_no_remote` (asked through
`Views::held_by_no_remote`): what a store holds whose commits
no remote-tracking branch of a remote it has reaches, as a list of
`HeldAlone` (`HeldKind`: a branch, a tag, a backup, edits set aside, a
savepoint, a commit a checkout stands on with no branch, or other). Empty means
every commit the store holds is on a remote as last fetched. The answer is only
as good as "as last fetched", so the judgment fetches first.

## Which stores a removal removes

`StoresRemoved` says it:

| Value | When | Stores removed |
|---|---|---|
| `OwnAndNested` | the checkout is the repo's own clone in the primary (`Checkout::Primary`) | the clone's store and every store nested in the checkout (`NestedCheckouts::removed_with`) |
| `Nested` | the checkout is a linked workspace of a store that outlives it | only the stores nested in the checkout |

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

A workweave checkout that is itself a standalone store, with no primary-side
clone to compare against, is refused (`clone-topology`, `RefusalKind::CloneTopology`) rather than removed:
nothing has established that its objects exist anywhere else.

`rwv member remove --delete` leaves such a clone
and refuses before it writes (`standalone-in-workweave`).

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
stands first, and hands that to `recover_letting_go` the same way. A removal that moves
the repo's own clone away (`Removal::Store`) calls `refuse_over_nested` itself.

The walk reads each directory of the checkout once, `target` and `node_modules`
included, which the removal goes on to read again to delete it.

## The order of the judgment

`RemovalRun::judged`, for the stores a run removes:

0. **Leave out a store that holds only what it fetched.** A nested store for
   which `goes` is `NestedGoes::OnlyFetched`, as both lists report it (refs
   only branches and remote-tracking branches, and a record of where its checkout stood that
   reaches back to its first entry and names only clones, checkouts and resets
   to commits its remote-tracking branches reach, none of those written by a push) is not asked for its commits, only for its edits:
   no remote's answer changes what removing it loses. The answer is false where
   the record is missing, expired in part, or names anything else. A commit,
   amend, merge, rebase, pull, cherry-pick or patch counts as made in it. The
   clone's own store is never excused this way.
1. **Ask the remotes, then judge.** The clone's own store is fetched through
   `fetch::pruning_fetch`, which keeps the superseded tips it sees. A nested one is
   never fetched that way: in a mirror a pruning fetch overwrites the refs somebody
   made. Its pruning drops only the branches its settings have it look for, so the clone's
   own remotes are then asked too, and none of their remote-tracking branches counts.
   `StoreOps::ask_remote` reads what each remote's refs name (git:
   `ls-remote`), and only where that does not settle it `StoreOps::bring_commits`
   brings the tips of the remote's branches, moving no ref; into a shallow store, only
   those it has a copy of, since any other would bring the history it was cut from.
   Stores are asked side by side. A remote that did not answer is named (`remote`, cause).
   A nested clone that is no submodule is first read against its remotes as last fetched,
   and asked about only where that leaves a ref over that is no stash: somebody may keep
   many such clones, and an untouched one goes with no network. Its questions share one
   deadline (`CLONES_ANSWER_WITHIN`), at which `bracket::run_until` ends git with every process it started,
   and they never prompt. With `--discard-unpublished` it is not asked.
   The run is listed first (`sync::RemovalRun`): each checkout it removes with its private
   directory and its nested stores.
   `StoreOps::fetched_from` says where a remote would be fetched from: the url
   as the VCS rewrites it (git: `remote get-url`, so `insteadOf` of every config counts and a
   push url does not), a relative one read from where git reads it. For a directory of this
   machine `vcs::RemotesLeft` looks at the store that opens there, not at the path: a clone
   of a linked checkout has the store of the primary behind it, which stays. Such a remote
   counts only where that store, and each it borrows objects from, is outside all the run
   removes. One where no repository stands now, one that goes too, or one that cannot be judged (a closed directory, a bundle, a partial clone)
   loses its url in the view that is judged, so what was fetched from it is on no remote.
   The others are always asked, first and with every flag. One with a cut history holds the
   commits read in it and none before.
   What a remote answers counts only by a ref that keeps it for everybody: not `HEAD`,
   `refs/worktree/`, `refs/bisect/` or `refs/rewritten/`, which are one checkout's and go with
   it, nor `refs/jj/`, where jj has what it hides, nor anything below `refs/rwv/` but a
   restore point's `refs/rwv/backup/`.
   Where a remote elsewhere is pushed to by another url than it is fetched from, or by a
   second one, a push wrote its remote-tracking branches though the place fetched from may
   never have had the commits. They settle nothing then, and it is asked as for what is left over.
   What is left of a store after that is looked for in the run's pool (`vcs::Pool`): what
   the remotes that stay hold of all the stores of the run. A commit is held where one of
   those stores has both it and an id of the pool that reaches it. What a remote answered in
   this run counts for every store. What was merely last fetched counts for a store that only fetched what it holds:
   another store may have heard since that the remote dropped it. So a working clone of a
   mirror goes with the mirror, while two clones that have only each other put nothing in,
   and both are named. A remote that goes is never followed.
   What the verb hands the engine is read as if no directory of this machine had been
   fetched from: the engine looks again, when a checkout removed before may have held one.
2. **A remote that did not answer refuses.** Without `--discard-unpublished` a
   store whose remotes could not all be confirmed refuses, even where what it
   holds cannot be read, as
   `remotes-unconfirmed` (`RefusalKind::RemotesUnconfirmed`), because what it
   holds that no remote has cannot be told. What a remote has is judged against
   the remotes as they answer now, never against a stale fetch, but for such a clone.
   Over one, the refusal says that rwv could not ask.
3. **Read what is held.** `vcs::reach::held_beyond` is read for each store, against
   what its remotes answered (`RemotesHold`): a ref is the store's own where no remote
   names its commit and no branch of one reaches it. A nested checkout's edits are
   those `uncommitted::edits_beside_drift` leaves: what a moved branch left behind is in
   a commit. A store that cannot be listed or read refuses as
   `dropped-repo-has-unique-commits` (`RefusalKind::DroppedRepoHasUniqueCommits`)
   rather than being assumed empty.
4. **Refuse what is held.** Anything held refuses as
   `dropped-repo-has-unique-commits`, naming each item of the clone's own store, one
   line for each nested one (`vcs::nested_lines`, which past five lines folds only those
   with nothing but edits), and the ways to keep it: publish it, commit what was set
   aside, drop
   the backups it names (`rwv restore-point drop`), or remove with
   `--discard-unpublished`.
5. **`--discard-unpublished` removes both**. Where the directories of a checkout
   cannot be listed, `workweave::open_for_removal` opens those this user owns, and the
   list is read again; another user's refuse as `unremovable-entries`. A list of stores that still
   could not be read refuses without it (`dropped-repo-has-unique-commits`) and is
   removed with it. It lets a removal go past an
   unconfirmed remote and past held items, a nested repository's edits included
   (`DISCARD_UNPUBLISHED_LETS_EDITS_GO`), and names what goes on stderr. An operation
   stopped in a nested checkout refuses under it too. It is
   `DiscardUnpublishedConsent`, minted only from that flag in `src/cli/consent.rs`
   (`from_flag`, `pub(in crate::cli)`), so no removal path carries the consent
   without the operator having typed the flag; nothing else discards.

No remote is asked where the removal removes no store.

## Who runs it

`RemovalCause` names the situation in a refusal and picks the rerun line:

| Cause | Verb |
|---|---|
| `DroppedFromLock` | a replay or relock whose merged manifest drops a member (`prune_dropped_repo`), in a workweave alone; the prune follows every member merge, so an aborted op prunes nothing |
| `RemoveDelete` | `rwv member remove --delete` |

Each runs the judgment before the manifest is written or any directory is
removed, so a refused removal leaves the state as it was. A prune whose
judgment refuses leaves the checkout in place: the next operation starts from
a manifest that no longer names it, and `rwv member remove --delete` is the
way to remove it.

## A dropped member's clone in the primary

A store goes only by a verb that names it, so `prune_dropped_repo` plans no
removal in the primary. It returns `MemberOutput::Left` with what
`LeftClone::of` (`src/left_clone.rs`) read: the other projects that list the
member, or else what the clone alone holds and the line that deletes it.
`rwv pull`, whose fast-forward and reset settle no checkout, reads the same.

What the clone alone holds comes in two parts, both read without a remote:

- `goes_unasked`: what the judgment above does not refuse over, so the line
  printed beside it deletes it. Ignored files, less the names an enabled
  integration declares (`Integration::tool_outputs`, at any depth) and the
  `disposable` paths; the store's own hooks; edits in files the VCS is told not
  to compare. `rwv member remove --delete` prints this part of a store it
  deleted.
- What the judgment refuses over: edits, a stopped operation, edits set aside,
  commits no remote has as last fetched, and what nested stores hold. A
  starting state that a branch or a checkout stands on too is not named
  twice.

A part that cannot be read is named as unread, and fails nothing.

## What it does not judge

- Edits in the checkout's own working tree: its view is read beside it, which refuses
  with its own state (`JudgedCheckout::held_by_edits_alone`), with the store variant of the
  choices where the removal removes a store.
- Whether a branch's commits are landed. That is the deletion rule
  (`src/deletion.rs`), which judges branches, not stores.
- A checkout the VCS can release without removing a store: its registration is
  released (`workweave::release_checkout`), and the store keeps everything.

## A whole workweave

`rwv workweave delete` and `rwv land --retire` ask one judge, `whose::judge`, about
everything that goes at once. `Removal::planned` (`src/whose/removal.rs`) lists what goes:
each checkout, whatever stands in its place, the records its clone keeps, the entries at the
root, the branches and their settings. `Removal::facts` reads what the judge is to know about
each, and `workweave::removal` (`src/workweave/removal.rs`) turns the verdicts into one of
three ends: `settle` refuses with all that is held, having written nothing; what is `Keep` is
kept as a restore point; what is `Named` is said once it has gone.

- The repositories inside a checkout, in an entry of the root or standing in a checkout's
  place are read with their own files and stores (`git::untouched`), at any depth. One whose
  store only ever fetched, by the measure of step 0 above, and has no remote on this
  machine, is asked about its files alone.
- Every other one's commits are first read here. Those no remote-tracking branch settles are
  asked for of the store's own remotes, then of the remotes of each other store that goes and
  has the commit too, all under one deadline. A remote that answers with branches whose
  commits are not here has them brought (`StoreOps::bring_commits`): objects alone, no ref,
  tag or record of a fetch. Under `--discard-unpublished` no remote elsewhere is asked,
  and its remote-tracking branches answer (`Holders::at_remote`).
- `RemotesLeft` reads a remote on this machine as above.
- What does not read is `Unknown`, which no flag lets go.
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
- `tests/sync/sync_prune_direction_test.rs` holds that each verb that drops a
  member leaves the primary's clone, and that the line it prints deletes it.
- `DiscardUnpublishedConsent` is minted only from the flag
  (`src/cli/consent.rs`); `src/sync.rs` has a unit test that
  `judge_store_checkouts` refuses when the claims cannot be read.
