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
This page is the contract for the judgment that stands in front of every
removal, in `src/sync.rs` (`plan_checkout_removal`, `RemovalRun::judged`)
and its callers.

## What the judgment asks

The one question is `vcs::reach::held_by_no_remote` (asked through
`Views::held_by_no_remote`): what a store holds whose commits
no remote-tracking branch of a remote it has reaches, as a list of
`HeldAlone` (`HeldKind`: a branch, a tag, a backup, edits set aside, a
savepoint, a commit a checkout stands on with no branch, a commit no ref holds
that the VCS lists all the same, or other). Empty means
every commit the store holds is on a remote as last fetched. The answer is only
as good as "as last fetched", so the judgment fetches first.

### What the VCS lists on no ref

`StoreOps::listed_beyond` answers with the commits the VCS shows its user that
none of the store's refs reaches. On git there are none. On jj a commit on no
bookmark is ordinary work (`src/jj/listed.rs`): every latest operation's view is
read and nothing is written, and a view that cannot be read refuses as a store
that cannot be read does. Each commit is named by its id, its change id and its
subject. A ref inside the store decides only how a commit is named, since it goes
with the store; the refs of rwv's own log (`refs/rwv/log/`) name nothing, so a
commit only they reach is asked about as if no ref held it.

Not on the list, because no work goes with them:

- what jj itself discards: no change and no description;
- the undescribed working-copy commit of a checkout that stands, whose files are
  newer and are judged as edits;
- an undescribed commit beside one with its parents and tree that a ref holds or
  the list names;
- commits jj hides, which are to jj what the reflog is to git;
- what git let go (`src/jj/let_go.rs`): the last ref that named the commit was
  moved or deleted by git, as an amend does, and not by a jj command. Taking in
  what git did hides these from jj's log, with the undescribed working-copy commit
  that git's move of HEAD replaced. The question recognizes them too, from jj's
  operations, so it answers the same before git's changes are taken in.

### A repository put back under its jj store

A clone's git repository restored from an older copy leaves a jj store beside it
that names commits the repository lacks. Every verb refuses it, and the refusal
(`src/jj/set_aside.rs`) prints the way out, which loses nothing:

- it names each commit jj lists on no ref that the repository still holds, from
  jj's last operation whose commits are all there, with the line that puts it on
  a branch; where that list cannot be read, it says so;
- `.jj` is moved to `.jj-set-aside-<n>` beside it, `<n>` the first free number,
  and never removed: it holds jj's log of operations. It is not moved into
  `.git`, which the next restore replaces. The `.gitignore` inside it keeps it out
  of what git and jj show, so `git clean -x` deletes it, as it does `.jj`;
- `rwv doctor --fix` in each workspace makes the store again. Any verb that may
  write does so as it opens a checkout whose store is gone or no longer has it
  (`lost_its_store`), before it judges the edits there. A verb that only reads
  names the checkout and that command.

### jj's store alone, when a repository is left

`rwv leave` (`src/leave.rs`, over `Leaving` in `src/vcs/leave.rs`) removes jj's
store and keeps git's. It asks the same list, and gives every commit on it a
branch before anything goes. Its steps are finished in all repositories in this
order: judge; lock each store and judge again; take in each checkout and make the
branches; let go of rwv's log and of `refs/jj/*`; remove each `.jj`. Every step reads where things stand and none is
recorded, so the same line finishes a run that was killed.

- A checkout whose HEAD is detached holds the commit it stands on, except where
  jj detached it. HEAD's reflog tells the two apart (`is_off_its_branch_by_jj` in
  `src/jj/present/leaving.rs`), since `jj commit` leaves HEAD on a commit that is
  on no branch.
- `refs/rwv/log/*` goes whole before the `.jj` does. An entry whose ref is there
  is one that can still be taken back.
- A `.jj` is renamed to `.jj-leaving` beside it and then deleted, so a kill never
  leaves half a store under the name jj opens.
- Where jj's store does not open, `refs/jj/keep/*` stays, since only those refs
  hold what the store would have named. It stays beside a `.jj-set-aside-<n>` too,
  whose commits the new store does not list. A store does not open where a file of
  it is missing or says nothing jj understands; a file that is there and cannot be
  read stops the run (`may_read_later` in `src/jj/leave.rs`).
- It holds `rwv-store.lock` of every repository from before the second judging until
  all are left, taken in the order of their paths, so no other rwv takes one of them
  up in the middle. It removes that file while it holds it. Whoever waited then finds
  that what it locked no longer stands at the name (`is_current` in
  `src/liveness.rs`), and tries again.
- Taking the lock settles a write a kill cut short, as every write does. One that can
  be neither finished nor put back stops the run there.
- `rwv-store-given-up/` stays, and so does an `rwv-store-old/` that no note stands
  beside: either may hold the only copy of a file.
- A checkout that waits on a conflict refuses (`LeaveBlock::Waits`), told by its
  `rwv-waits`, and neither that file nor its `refs/rwv/waits/` ref goes. Where the
  checkout's directory is gone, both stay, and the output names the ref.
- An entry of the operation log that is open in any workspace refuses, since taking
  it back needs the refs and the store that would go.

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
its own store, each linked worktree's. A checkout that no longer stands has no
index to read: a workweave whose directory is gone is judged by the stores its
store keeps for its record (`NestedCheckouts::kept_for`, git: every repository
under the `modules` directory of the worktree registration), which go with the
record. Each is listed with what of it goes (`NestedGoes`): the store; the store, holding
only what it fetched; the working tree alone, for a linked worktree and a checkout whose
store lies outside, whose edits and detached HEAD are asked for; or nothing readable, with
git's reason. Git reads past a repository it cannot read to the one around it, so an answer
counts only where git's root is the directory asked about. A clone jj made without `.git`
beside its files is listed by its store below `.jj`, with the files no commit under
`refs/jj/keep/` holds as they stand: jj takes edits in only when it next runs. That is read
through a scratch index and object directory, and jj is not run. A store whose backend makes no nested checkouts has none to list. A `sync::Leaving` made for it lists its stores for that judgment, and the retire reads
the branch the record has checked out through `StoreView::registration` in place
of the workspace state that went with the directory.

A workweave checkout that is itself a standalone store, with no primary-side
clone to compare against, is refused (`clone-topology`, `RefusalKind::CloneTopology`) rather than removed:
nothing has established that its objects exist anywhere else.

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
   directory and its nested stores, and the workweave's directory. All of a delete, a
   retire or an undo is one run, so that no remote counts which a later checkout takes along.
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
   it, nor `refs/jj/`, where jj has what it hides, nor what rwv keeps for
   an operation or an entry of its log (`refs/rwv/pre-op/`, `refs/rwv/log/`). A restore
   point's `refs/rwv/backup/` counts.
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
   a commit. A
   store that cannot be listed or read refuses as
   `dropped-repo-has-unique-commits` (`RefusalKind::DroppedRepoHasUniqueCommits`)
   rather than being assumed empty.
4. **Refuse what is held.** Anything held refuses as
   `dropped-repo-has-unique-commits`, naming each item of the clone's own store, one
   line for each nested one (`vcs::nested_lines`, which past five lines folds only those
   with nothing but edits), and the ways to keep it: publish it, commit what was set aside, put a
   commit on no branch on one, drop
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

`--discard-unpublished` is accepted only where a landing's retire stopped over
what the stores it removes hold: with `--continue` of a `land`, and only when
the op record's phase is `retire`. Anywhere else it refuses as
`inapplicable-flag` (`RefusalKind::InapplicableFlag`); the retire's own stop
lists what it would remove.

## Who runs it

`RemovalCause` names the situation in a refusal and picks the rerun line:

| Cause | Verb |
|---|---|
| `DroppedFromLock` | a replay or relock whose merged manifest drops a member (`prune_dropped_repo`); the prune follows every member merge, so an aborted op prunes nothing |
| `RemoveDelete` | `rwv member remove --delete` |
| `WorkweaveDelete` | `rwv workweave delete` (`judge_nested_stores`, each checkout of the workweave) |
| `Undo` | `rwv undo` of a verb that made the checkout (`src/jj/undo/plan.rs`); it takes no discard flag and offers none, and opens no directory |
| `Retire` | `rwv land --retire`, and `delete_workweave_for_retire`, which carries the consent a `--continue` of the retire passes |

Each runs the judgment before the manifest is written or any directory is
removed, so a refused removal leaves the state as it was. A prune whose
judgment refuses leaves the checkout in place: the next operation starts from
a manifest that no longer names it, and `rwv member remove --delete` is the
way to remove it.

## What it does not judge

- Edits in the checkout's own working tree: its view is read beside it, which refuses
  with its own state (`JudgedCheckout::held_by_edits_alone`), with the store variant of the
  choices where the removal removes a store.
- Whether a branch's commits are landed. That is the deletion rule
  (`src/deletion.rs`), which judges branches, not stores.
- A checkout the VCS can release without removing a store: its registration is
  released (`workweave::release_checkout`), and the store keeps everything.

## Pins

- `tests/weave/workweave_submodule_test.rs` and
  `tests/scenario/scenario_harness_test/scenarios.rs` hold the refusals of an
  unconfirmed remote and of held items, each as a literal
  `RefusalKind::RemotesUnconfirmed` or `DroppedRepoHasUniqueCommits`.
- `DiscardUnpublishedConsent` is minted only from the flag
  (`src/cli/consent.rs`); `src/sync.rs` has a unit test that
  `judge_store_checkouts` refuses when the claims cannot be read.
