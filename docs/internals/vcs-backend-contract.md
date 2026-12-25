# What the seam requires of a backend

> **Implementation, not interface.** Nothing in this document is a stable
> surface: the structures described here may change without notice, and
> operating on them directly — with shell tools, file edits, or git commands
> against rwv-managed state — is not supported. Operations on or between
> workweaves go through rwv verbs. If you need an operation no verb provides,
> that is a UX gap: file it rather than working around it at the file level.

`Vcs` (`src/vcs.rs`) is the whole VCS surface. Core states every rule in terms
of branches, remotes, ancestry and commits and computes every fact itself; a
backend supplies the operations below and owns every spelling. `GitVcs`
(`src/git.rs`, `src/git/`) is the one implementor. This page states what a
second one must provide, so the trait's shape is a requirement and not an
accident of git. The principle and its worked examples are in
[`./vcs-as-seam.md`](./vcs-as-seam.md);
[`vcs-views.md`](./vcs-views.md), [`vcs-store-writes.md`](./vcs-store-writes.md),
[`vcs-checkout-operations.md`](./vcs-checkout-operations.md) and [`vcs-carry.md`](./vcs-carry.md) hold the
rules each group of operations keeps, [`vcs-checkout-writes.md`](./vcs-checkout-writes.md) the rules a
bracketed write keeps, and
[`git-floor.md`](./git-floor.md) says which git release the git backend runs on.

## What core never does

- Spell a remote: a remote crosses the seam as a `RemoteHandle`, which only a
  backend constructs and which does not give its name back. Core reaches one by
  role.
- Spell a ref, a flag, a path argument or a command: `GitCommand`
  (`src/git/argv.rs`) is the only way git is spawned.
- Read a VCS's wording: outcomes are told apart by exit status, by formats the
  VCS documents for machines, or by the repository's state.
- Print a VCS action itself: an operator's VCS-specific line is an `Action`
  named in VCS-general words, which the backend spells with `Vcs::advice`,
  printed as "VCS action (git: ...)"; where a backend has no spelling,
  `Action::said` stands alone.
- Spell a revision: an rwv command shown to the operator names a commit by
  its id, or, where none exists yet, by `Action::NameCurrentCommit` as the
  backend spells it.

## What a backend provides

Each group is a capability. A method is a requirement when core cannot compute
its answer from the others.

| Capability | Methods (not exhaustive) | Requirement |
|---|---|---|
| Identity and readiness | `Vcs::identity` (`Identity`: `name`, `minimum_release`, `readiness`) | the oldest release of the tool the backend runs on, and whether the installed one meets it |
| A checkout's view | `CheckoutOps::view`: what the checkout is on and the commit it stands on, where its files were last brought (`standing`, from the checkout's own record of its moves), its edits with each conflict's kind, the operation it is stopped in and the branch that operation moves when done, and the VCS's own in-use mark | one read of the checkout's state at one moment, a plain value core keeps; git: `status --porcelain=v2`, `ls-files -v` for the paths git is told not to compare, and file reads of `HEAD`, its log and the operation markers |
| Display names | `StoreOps::display_names` | the names display text shows for given commits, answered from a `StoreView` with no read (git: tags, a release-shape name first); never a pin |
| Observation | `CheckoutOps::resolve`, `StoreOps::view` (`StoreView`: `tip`, `named_branches`, `branch_tips`) | read refs; no observation moves anything. `resolve` takes a `Spelled` revision, reads it where the checkout stands, and refuses a spelling two refs answer to with different commits |
| History | `StoreOps::history`: `relation` (same, ahead *n*, behind *n*, diverged, unrelated), `merge_bases`, `commits` of a `Range`, `file_in_each` (one path in many trees), `held`, `files`, `changed_paths`, `patch_equivalents`, `diff` | facts about commit ids, true in any store that holds them: the backend may keep each answer for the life of the store; an id the store lacks is `NotInStore`, never kept; the patch-equivalence fact is advice and never settles anything; `diff` is text for the operator, never judged |
| Roles of remotes | `StoreOps::url_remote`, `StoreOps::add_remote`, `ProjectStore::record_url_remote`; the `StoreView`'s `roles` and `push_target`, `upstream_tip`, `copy`, `project_url_remote`, `home_remote`, `branch_push_targets`, `takes_in_from`, `copies_of`, `recorded_urls` | resolve each role from the url and the VCS's own configuration; the project repo's url remote is recorded by the verb that created it |
| Relation to refs | `vcs::reach::reached_by_remote`, `held_beyond`, `held_by_no_remote`: functions over a store and its `StoreView`, not seam methods; `History::commits` of a `Range` whose `excluding` the view supplies; `StoreOps::listed_beyond`, the commits the VCS lists to its user that no ref reaches (git: none) | ancestry against what refs hold, and what is work to the VCS though no ref holds it |
| Fetching | `StoreOps::fetch` (takes a `&FetchClaim`, returns the `Effect`) | a pruning fetch that reports what it could not complete and keeps superseded tips |
| Ref writes with proof | `CheckoutOps::bring` (`BringTo::Advance` with a `MoveWarrant`, `Detach`, `Switch`), `StoreOps::move_branch` (compare-and-swap; `BranchMove::Gone` takes a `DestroyProof`), `StoreOps::set_takes_in_from`, `StoreOps::rename_branch`, `StoreOps::push` (`Publish::Tip` with a `Replace`, `Publish::Gone` with a `DestroyProof`); each returns the `Effect` it made true | the kinds in [`branch-model.md`](./branch-model.md); a ref moved without a checkout moves by compare-and-swap against the tip read |
| Project store (optional: `Vcs::project_store`, required of the project repo's backend) | `ProjectStore::records_branch`, `records_tip`, `write_records`, `advance_records` (returns the `Effect`), `publish_records`, `record_url_remote`, `merge_driver` | build a commit from file contents and parents, and move a ref to it conditionally; the records branch needs nothing else ([`records-branch.md`](./records-branch.md)). A member's backend need not have one; core refuses `Refused { Why::Unsupported }` where a project repo's lacks it |
| History-changing operations | `CheckoutOps::integrate` (`Integration::Replay`, `Merge`, `Copy`) and `resume`; `History::merge`, a tree merge written into no checkout; `StoreOps::write_commit` and `compose_rewrites` | each reports what it did in its record (`Rewrites`: which old commit became which, which were copied from where, a copy that came out empty) and stops on a conflict as the VCS does |
| Operations in progress | the view's `stopped` (the operation and the branch it moves when done), `CheckoutOps::conflicts` (each side's content), `CheckoutOps::picks`; a stopped operation is canceled by `StoreOps::restore` | observe the operation a checkout is stopped in and cancel it; core never reads the VCS's own markers |
| Savepoints and backups | `StoreOps::file_savepoints`, `drop_savepoints`, `StoreView.kept`, `StoreOps::plan_restore`, `restore`, `keep`, `drop_backup`, `guard_backups`; `CheckoutOps::keep_edits`, `read_backup`, `restore_backup`, `anchor_backups`; the `CheckoutView`'s `unanchored` | refs rwv owns, one per ref an operation may move; a slot is a backup with a fixed name whose earlier values stay readable |
| Checkouts and stores | `Vcs::open`, `Vcs::open_store`, `CheckoutOps::private_dir`, the `StoreView`'s `checkouts` (`holders`, `gone_holders`, `home`, `registration`), the `CheckoutView`'s `recorded_elsewhere` and `left`, `StoreOps::nested` (`NestedCheckouts::removed_with`, gitlinks and repositories made in its files included, and `kept_for`, each nested store with what of it goes: `NestedGoes`); `StoreOps::linked` (`LinkedCheckouts::create_checkout`, `remove_checkout`, `remove_checkout_letting_go`, `repair_registrations`, `recover`, `recover_letting_go`) | the relation between a workspace and the store whose refs it shares; a per-workspace private directory where workspace state lives; for a checkout that no longer stands, the stores the store keeps for its record and the branch the record has checked out |
| Working copy | `CheckoutOps::bring` (`BringTo::BranchTip` with an `EditsPolicy`: `Refuse`, `Carry`, `SetAside`; `TakeFilesAsEdits`), `stage` (`Staging`: the next-commit record written apart from a commit), `commit` (`CommitWhat`; a commit of paths takes their next-commit versions), `ignored` (the files the ignore rules hide, which the view does not list), `Vcs::has_commit_identity` | edits are observed and carried or set aside by the backend |
| Lock driver (optional: `ProjectStore::merge_driver`) | `MergeDriver::state`, `install`, `declare`, `merging_commits` | the VCS runs `rwv lock --merge-driver` when it merges `rwv.lock`; where it cannot run, the command merges the text as the VCS would, so a conflict is marked, never a silent side. Without one, `rwv.lock` merges as text and a conflict stops for the operator |
| Leaving a repository (optional: `Vcs::leaving`) | `Leaving::judge`, `unfinished_verbs`, `lock`, `hold`, `release`, `remove`, `remove_log`, `restore_points`, `drop_setting` | each step is safe to run again and is finished in every repository before the next begins; nothing is removed before every commit the engine listed is on a ref ([`store-removal.md`](./store-removal.md)) |

## The methods of each trait

Each trait declares exactly the methods listed here; `each_seam_trait_declares_exactly_the_methods_its_table_names` in `tests/source/seam_surface_test.rs` reads the declarations and fails on a method added or removed without its entry, and `the_contract_lists_each_methods_the_table_names` fails on a page that lacks one. A designed method is one of the seam's entry points; an extra stands beside them for the reason given.

### `Vcs` (`src/vcs.rs`)

Designed: `identity`, `open`, `open_store`, `project_store`, `advice`.

- `init_repo`: the designed init, for a repository with a checkout of its own.
- `init_bare_repo`: the designed init, for a repository with no checkout of its own.
- `clone_repo`: the designed clone, by the name it was built under.
- `mend_marked_bare`: the repair of a clone `open` refuses as marked bare, which no handle exists to make.
- `refuse_if_unwritable`: asked before a verb's first write, of a store that no write has opened yet; a view is read alike where the store can be written and where not.
- `has_commit_identity`: the VCS's settings, read before the repository a verb commits in exists, where no view can hold them.
- `outdated_tool`: the tool people run beside rwv on the same stores, asked by doctor alone and of the whole host, which no view covers.
- `leaving`: how a repository stops being rwv's, asked by `rwv leave` alone: what goes and what has to be kept first is the backend's to know.

### `StoreOps` (`src/vcs/handle.rs`)

Designed: `id`, `view`, `history`, `display_names`, `move_branch`, `set_takes_in_from`, `rename_branch`, `file_savepoints`, `plan_restore`, `restore`, `drop_savepoints`, `keep`, `drop_backup`, `guard_backups`, `record`, `release`, `fetch`, `take_from`, `push`, `add_remote`, `drop_unclaimed`, `linked`.

- `fetched_from`: where a remote would be fetched from by the url the VCS makes of the one recorded, and what stands there, which only the VCS's own settings say.
- `ask_remote`: what a remote's refs name now, asked before a store goes.
- `bring_commits`: a remote's commits brought to a store whose refs are to stay.
- `take_tags`: the tag half of a fetch: moves the tags core judged no live lock pins.
- `listed_beyond`: the commits the VCS lists to its user that no ref holds, read only where a store is judged for removal, so no view pays for it.
- `url_remote`: the remote a url names, read from the view, named by the VCS when absent.
- `repoint_remote`: a remote pointed at the url its repository moved to, as a moved weave needs.
- `nested`: checkouts nested in the store's checkouts, a capability as linked ones are.
- `shared_dir`: where rwv's own files live beside a store, which is the backend's to know.
- `refuse_unlandable`: the commits of a landing that hold a file otherwise than the VCS stores it, or in conflict, which only a backend another tool writes beside can have.
- `refuse_to_join`: refuses where a commit one side would bring to the other is in conflict, or, for an act that merges the two or copies one onto the other, one of the three it is merged of is, said with the way to settle it. No merge of three trees is made of one in conflict: its sides and its base count there beside the other two, a text can cancel out that nobody took back, and what comes out may be the text from before both. On the jj engine `src/jj/three.rs` makes every such merge, of three trees each known to be in no conflict, and the planners of sync, land, pull, update and cherry-pick ask before anything moves. For edits it is asked per file: those that meet a file in conflict in the commit they leave or go onto are refused, and the others are merged with the files in conflict left out.
- `unsettled`: the first of the commits a step would carry that is in conflict, or takes its change against one that is, said with the command that settles it. Sync, cherry-pick and the carrying of dependents ask before anything moves, and `integrate` and `resume` ask the same before they write.
- `write_commit`: a commit written with no ref moved, for a branch to take by a move.
- `compose_rewrites`: an operation record's rewrites composed with core's own, kept whole.

### `CheckoutOps` (`src/vcs/handle.rs`)

Designed: `dir`, `store`, `is_store_home`, `resolve`, `view`, `plan_bring`, `bring`, `commit`, `integrate`, `resume`, `conflicts`, `keep_edits`, `recover`, `read_backup`, `restore_backup`.

- `ignored`: the files the VCS's ignore rules hide, which a view does not list, since listing them would cost every view's read a walk of ignored directories.
- `at_rest`: where HEAD stands for a checkout nothing is stopped or held in, read without the edits a view lists, since deciding that a member need not move would otherwise cost every member a status.
- `files_stand_at_head`: whether a checkout at rest has its files at the commit it stands on, by its own record of its moves and without the edits a view lists, since judging that a member needs no drift refresh would otherwise cost every member a status.
- `picks`: a version of a conflicted path read region by region as the VCS marks them.
- `uncompared`: the paths the VCS does not compare, asked of any path, which a view does not list.
- `refuse_edits_it_cannot_move`: whether every edit can go along to another commit, asked before anything moves, since a view names an edit its backend cannot store like any other. It refuses as well what stands where one of the two commits is in conflict and is somebody's, a file git does not track or ignores among it: git may show no file there, while jj has it as its own and takes it away with the commit. What git has of the commit there is nobody's, and so is a file that is to the byte what jj writes for the conflict; where that cannot be told it is an edit. The write asks the same again, and so do an undo's plan, a checkout that follows a branch jj moved, and an abort, which keeps it in a restore point.
- `tracked`: what a checkout writes for each tracked file, which settling and placing read.
- `place`: files placed over an existing checkout's own, verified and repaired.
- `release_unreachable`: a hold whose holder this host cannot check, taken over.
- `discard_captured`: a working file put back once its bytes are kept elsewhere.
- `private_dir`: where rwv's own files live beside a checkout, which is the backend's to know.
- `stage`: the next-commit record written apart from a commit: a commit of paths takes their next-commit versions, so a version that is not the file's, a composed result's resolutions, a file untracked but kept, and a rewrite that changed no content are each recorded here first.
- `next_commit_version`: the next-commit version of one path, read as text.
- `anchor_backups`: the name of a backup a stopped or interrupted write names made again where it was lost, which only that write's own record can say where to put.

### `History` (`src/vcs/history.rs`)

Designed: `relation`, `merge_bases`, `commits`, `file_in_each`, `files`, `changed_paths`, `merge`, `patch_equivalents`.

- `diff`: the change between two commits' trees as text the operator reads.
- `held`: which of many ids name a commit the store holds, asked at once, where a range or a file read refuses at the first it lacks.

### `LinkedCheckouts` (`src/vcs/capability.rs`)

Designed: `create_checkout`, `remove_checkout`, `repair_registrations`, `recover`.

- `remove_checkout_letting_go`: a removal given what its caller read in the nested stores and answered for.
- `recover_letting_go`: a removal cut short, finished given the same.

### `ProjectStore` (`src/vcs/capability.rs`)

Designed: `records_branch`, `records_tip`, `write_records`, `advance_records`, `publish_records`, `record_url_remote`, `merge_driver`.

### `MergeDriver` (`src/vcs/capability.rs`)

Designed: `state`, `install`, `declare`, `merging_commits`.

### `NestedCheckouts` (`src/vcs/capability.rs`)

- `recorded`: the nested checkouts a workspace records.
- `holds`: whether a store's copy holds a nested checkout's commit.
- `create`: a nested checkout made from the local copy or upstream.
- `standing`: where a nested checkout stands against the commit its workspace records.
- `follow`: a nested checkout moved to the commit its workspace records.
- `discard`: a nested checkout's creation undone.
- `fetch`: a recorded commit fetched into the local copy.
- `removed_with`: the nested stores a checkout's removal takes, each judged before it goes.
- `kept_for`: the nested stores kept for a linked checkout's record, which go with it.

### `Placer` (`src/vcs/capability.rs`)

- `plan`: core told what a checkout may have placed.
- `place`: core asked to place one path.

### `Leaving` (`src/vcs/leave.rs`)

- `judge`: what stands in the way of leaving, read whole before anything is written.
- `unfinished_verbs`: the verbs the engine's own log shows begun: taking one back needs what leaving removes.
- `lock`: every other rwv kept from the store across all the steps, and a write cut short there ended.
- `hold`: each commit only the engine lists put on a branch, before anything that reaches it goes.
- `release`: the refs and settings rwv and its engine keep for themselves dropped, what only such a ref held made a restore point.
- `remove`: what the engine keeps beside the store and in each checkout, removed last.
- `remove_log`: the weave's own log of operations, whose open entries only the engine can tell.
- `restore_points`: what stays for the operator, read without the engine's store being made again.
- `drop_setting`: one value of a setting taken out of the store's configuration, the operator's own left there.

## What the seam holds by type

The types in `src/vcs.rs` that carry a rule rather than data:

- `DestroyProof` and `BackupWitness`, the no-loss warrant;
- `FoundBranch`, the only thing a worktree is born on;
- `VcsError`, one channel for every way a call ends short: `Refused`, nothing
  written unless its effect says otherwise, with the `Why` core reads (moved,
  replaced, an ambiguous spelling naming each meaning, ...); `Open`, a
  directory that is no checkout or whose records do not read; `NotInStore`, an
  id the store lacks; and `Failed`, what failed and the backend's account,
  never matched by core, with `ran` telling a VCS that answered with a failure
  from one that could not be run or read, so a backend reads only the first
  as an answer. A spelling that names nothing is no failure: `resolve` answers
  `None`, and core refuses `revision-not-found` itself;
- `CloneUrl` (`src/registry.rs`), the only URL a method hands the VCS;
- `RemoteHandle`, `ResolvedRevisionId` (serializes, does not deserialize),
  `SavepointKey`.

## What is not mechanized

A path turned into a `&str` by hand and given to a text slot is a review catch,
not a compile error. The residue is stated in
[`./vcs-as-seam.md`](./vcs-as-seam.md).
