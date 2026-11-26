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
accident of git. The operator-facing contract is
[`../explanation/joints/vcs-as-seam.md`](../explanation/joints/vcs-as-seam.md);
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
  `Action::said` stands alone. `Vcs::hint(VcsAction)` still spells the
  advice of the flows not yet moved onto actions.
- Spell a revision: an rwv command shown to the operator names a commit by
  its id, or, where none exists yet, by `Action::NameCurrentCommit` as the
  backend spells it.

## What a backend provides

Each group is a capability. A method is a requirement when core cannot compute
its answer from the others.

| Capability | Methods (not exhaustive) | Requirement |
|---|---|---|
| Identity and readiness | `name`, `minimum_release`, `tool_readiness` | the oldest release of the tool the backend runs on, and whether the installed one meets it |
| A checkout's view | `CheckoutOps::view`: what the checkout is on and the commit it stands on, where its files were last brought (`standing`, from the checkout's own record of its moves), its edits with each conflict's kind, the operation it is stopped in and the branch that operation moves when done, and the VCS's own in-use mark | one read of the checkout's state at one moment, a plain value core keeps; git: `status --porcelain=v2`, `ls-files -v` for the paths git is told not to compare, and file reads of `HEAD`, its log and the operation markers |
| Display names | `StoreOps::display_names` | the names display text shows for given commits (git: tags, a release-shape name first); never a pin |
| Observation | `CheckoutOps::resolve`, `StoreOps::view` (`StoreView`: `tip`, `named_branches`, `branch_tips`) | read refs; no observation moves anything. `resolve` takes a `Spelled` revision, reads it where the checkout stands, and refuses a spelling two refs answer to with different commits |
| History | `StoreOps::history`: `relation` (same, ahead *n*, behind *n*, diverged, unrelated), `merge_bases`, `commits` of a `Range`, `file`, `files`, `changed_paths`, `patch_equivalents` | facts about commit ids, true in any store that holds them: the backend may keep each answer for the life of the store; an id the store lacks is `NotInStore`, never kept; the patch-equivalence fact is advice and never settles anything |
| Roles of remotes | `url_remote`, `StoreOps::add_remote`, `ProjectStore::record_url_remote`, `push_target`, `push_branch`, `upstream`; the `StoreView`'s `roles` and `project_url_remote`, `home_remote`, `branch_push_targets`, `takes_in_from`, `copies_of`, `recorded_urls` | resolve each role from the url and the VCS's own configuration; the project repo's url remote is recorded by the verb that created it |
| Relation to refs | `reached_by_remote`, `unpushed_commits`, `held_by_no_remote`, `superseded_tips` | ancestry against what refs hold |
| Fetching | `StoreOps::fetch` (takes a `&FetchClaim`, returns the `Effect`) | a pruning fetch that reports what it could not complete and keeps superseded tips |
| Ref writes with proof | `advance_attached_ref`, `advance_detached_head`, `StoreOps::move_branch` (compare-and-swap; `BranchMove::Gone` takes a `DestroyProof`), `StoreOps::set_takes_in_from`, `StoreOps::rename_branch`, `StoreOps::push` (`Publish::Tip` with a `Replace`, `Publish::Gone` with a `DestroyProof`); each returns the `Effect` it made true | the kinds in [`branch-model.md`](./branch-model.md); a ref moved without a checkout moves by compare-and-swap against the tip read |
| Project store (optional: `Vcs::project_store`, required of the project repo's backend) | `ProjectStore::records_branch`, `records_tip`, `write_records`, `advance_records` (returns the `Effect`), `publish_records`, `record_url_remote`, `merge_driver` | build a commit from file contents and parents, and move a ref to it conditionally; the records branch needs nothing else ([`records-branch.md`](./records-branch.md)). A member's backend need not have one; core refuses `VcsError::Unsupported` where a project repo's lacks it |
| History-changing operations | `rebase`, `replayed`, `take_rewritten`, `merge_as_refs`, `commit_merge`, `copy_commit`, `continue_copy`, `tree_merges` | each reports what it did (which old commit became which, which commits were copied from where, a copy that came out empty) and stops on a conflict as the VCS does; `tree_merges` is optional, the caller takes its fallback on `None` |
| Operations in progress | `branch_under_rebase`, `conflict_sides`, `cancel_in_flight_op`, `ending_stopped` | observe the operation a checkout is stopped in and cancel it; core never reads the VCS's own markers |
| Savepoints and backups | `StoreOps::file_savepoints`, `StoreOps::drop_savepoints`, `StoreView.kept`, `plan_ref_restore`, `execute_ref_restore`, `plan_checkout_restore`, `execute_checkout_restore`, `StoreOps::keep`, `StoreOps::drop_backup`, `keep_in_slot`, `backup_edits` | refs rwv owns, one per ref an operation may move; a slot is a backup with a fixed name whose earlier values stay readable |
| Checkouts and stores | `Vcs::open`, `Vcs::open_store`, `CheckoutOps::private_dir`, the `StoreView`'s `checkouts` (`holders`, `gone_holders`, `home`), `nested_stores` (gitlinks included), `stores_kept_for`, `holds_only_what_it_fetched` (nested stores only); `StoreOps::linked` (`LinkedCheckouts::create_checkout`, `remove_checkout`, `repair_registrations`, `recover`) | the relation between a workspace and the store whose refs it shares; a per-workspace private directory where workspace state lives; for a checkout that no longer stands, the stores the store keeps for its record and the branch the record has checked out |
| Working copy | `carry_edits_onto`, `check_out_branch`, `set_edits_aside`, `stage_paths`, `commit_only`, `has_commit_identity` | edits are observed and carried or set aside by the backend |
| Lock driver (optional: `ProjectStore::merge_driver`) | `MergeDriver::state`, `install`, `declare`, `merging_commits` | the VCS runs `rwv lock --merge-driver` when it merges `rwv.lock`; one that cannot run fails the merge into the VCS's ordinary conflict, never a silent side. Without one, `rwv.lock` merges as text and a conflict stops for the operator |

## What the seam holds by type

The types in `src/vcs.rs` that carry a rule rather than data:

- observation witnesses (`AttachedRef`, `UnbornRef`, `DetachedHead`) no one but
  `vcs::head_attachment`, from a view it reads, constructs, and `verify_attachment`, which
  fails with `VcsError::StaleRefWitness` when the world moved;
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

One message site in core still writes `origin` as a literal (the doctor's
`origin-url-mismatch` rendering, whose wire kind carries the word too), and a
path turned into a `&str` by hand and given to a text slot is a review catch,
not a compile error. The residue is stated in
[`../explanation/joints/vcs-as-seam.md`](../explanation/joints/vcs-as-seam.md).
