# The branch model

> **Implementation, not interface.** Nothing in this document is a stable
> surface: the structures described here may change without notice, and
> operating on them directly — with shell tools, file edits, or git commands
> against rwv-managed state — is not supported. Operations on or between
> workweaves go through rwv verbs. If you need an operation no verb provides,
> that is a UX gap: file it rather than working around it at the file level.

What a branch is for in rwv, the rule that governs every ref write, and the
types that make the rule hold by construction. This is the maintainer
contract for someone changing ref-handling code in `src/`. The operator-facing
statements are
[`../explanation/joints/workweave-hierarchy.md`](../explanation/joints/workweave-hierarchy.md)
and
[`../explanation/joints/workweave-lifecycle.md`](../explanation/joints/workweave-lifecycle.md).
The records, alignment, landing and removal contracts have pages of their own:
[`records-branch.md`](./records-branch.md),
[`alignment-engine.md`](./alignment-engine.md),
[`landing.md`](./landing.md), [`store-removal.md`](./store-removal.md).

## What a branch is

A branch is never identity, but it routes work.

- A **project branch** carries `rwv.toml` and `rwv.lock` and has a **mode**
  (`records::Mode`): `feature`, which lands into a **target** and whose `owned`
  and `fork` members sit on branches of its own name, or `declared`, whose
  members sit on the branches its member entries name. The mode and the target
  are the branch's **record**, kept on the records branch and published with the
  branch it describes. The record answers where the branch lands (git's
  `branch.<b>.merge`); the target's `history` setting answers how it is taken in
  (git's `branch.<b>.rebase`).
- A **member branch** belongs to a label (a declared branch of a member some live
  weave branch declares) or to a feature (a branch named after the feature). A
  branch no live weave branch declares and no record names is an ordinary branch
  rwv neither protects nor owns.
- A branch the operator made by hand is legal and unaccounted: while a place sits
  on one holding commits nothing else reaches (its stray set), alignment refuses
  to move that place off it; afterwards it is an ordinary branch.
- A minted name (`<project>--<workweave>`) is never published, nor is its
  record. Which branch a workweave was created from is provenance only: no verb
  reads a workweave's `parent` to decide where work lands.
- There are no purpose types and no record of who made a ref. What rwv may
  destroy is decided from the refs and the records, never from a record that rwv
  created a ref.
- A branch is checked out in at most one place; the primary is a place like any
  workweave. A member rests detached only where rwv detached it, and only for
  the reasons alignment names.
- The identity of a place is the VCS's linked-worktree relation: the workweave
  marker and the index entry are two records of it, and a verb repairs whichever
  disagrees (`src/workspace/reconcile.rs`); the destructive verbs refuse on any
  disagreement instead.

## The rule: four kinds of ref write

Every ref write rwv performs is exactly one of four kinds, and the kind decides
what proof it needs. The `Vcs` methods are grouped by kind in `src/vcs.rs`.

| Kind | What it is | The proof the method takes |
|---|---|---|
| **MOVE** | a branch or a detached HEAD moves along its own history or to a named place | the checkout's view, which a bring (`BringTo::Advance`, `Detach`, `Switch`) checks the checkout still stands on under its hold; an advance takes a `MoveWarrant`: a fast-forward, or a move off a tip a `BackupWitness` holds |
| **ATTACH** | HEAD is pointed at a branch, or a worktree is born on one | a `FoundBranch` for a birth (`LinkedCheckouts::create_checkout`), a `Departure` for a checkout leaving its attachment (`src/alignment.rs`), a consent token otherwise |
| **DESTROY** | a branch is deleted | the deletion rule's plan (`src/deletion/planned.rs`), which the writer writes only where each tip is still the one judged; outside it a `DestroyProof` (`BranchMove::Gone`) |
| **DESTROY-STORE** | an object store goes with a checkout | no method: it is not a ref operation, and the judgment that stands in front of it is [`store-removal.md`](./store-removal.md) |

### The no-loss warrant

rwv destroys a ref only under a warrant proving nothing becomes unpreserved:
the deletion rule's landed clause, a backup holding what
the ref held, or a named consent. The rule's plan carries the backup and the
deletion together, so the one is never written without the other. A verb that
deletes a branch of its own making outside a plan, and a drop of a backup, pass
a `DestroyProof`. It is an opaque
struct over a private enum, so no code writes the landed variant without
running the ancestry check it certifies, and it names the store, the branch and
the tip it was proved about; a deletion (`vcs::destroy`, which is
`StoreOps::move_branch(BranchMove::Gone)`) takes the proof and no name,
and a branch that moved since is left.

- `DestroyProof::landed` runs the check: `Some` only when the branch's tip is
  an ancestor of one of the tips given, which outlive it.
- `DiscardUnlandedConsent`, minted only from `--discard-unlanded`
  (`src/cli/consent.rs`), is what the rule asks for before it plans the
  deletion of a branch that has not landed, with its backup.
- `BackupWitness` is minted only by `StoreOps::keep`, so a value of the type
  proves the ref exists on disk.

`FoundBranch` is the branch the alignment rules found in a store, with the
revision a birth would start it at; a worktree is born only on one. The
witnesses and `FoundBranch` have no `as_str`, so a proof cannot be laundered
back into a string. `tests/source/branch_model_compile_fail_test.rs` pins each
of these by compiling a snippet that must fail.

### Consent tokens

Consent tokens live in `src/cli/consent.rs`, minted only from their named flag
(`from_flag`, `pub(in crate::cli)`) or, on a `--continue`, from the op record
`run` resolved. A blanket override does not exist: each token names the one
thing it destroys (`DiscardUnlandedConsent`, `DiscardUnpublishedConsent`,
`DiscardUncommittedConsent`, `OverwriteConsent` naming repos, and the drift and
claim tokens). That privacy is why `src/main.rs` stays empty.

## The deletion rule

`src/deletion.rs` decides every deletion made by `branch delete`,
`workweave delete` and `land --retire`; none decides one itself. What belongs
to a weave branch `W` is the project branch `W` and, in each member `W`'s
`rwv.toml` lists, the branch named `W` that no live weave branch declares.
They are judged by `judge` with everything else that goes
([`store-removal.md`](./store-removal.md)), the branch alone by
`deletion::delete_branch`: `Rule::over` refuses a claim, a target no record names
and a flag that makes no sense, `Rule::settled` asks the remotes where a branch
stays that may have landed since, and `Rule::carried_out` has the writer write the
verdicts.

- **Asking** (`src/deletion/remotes.rs`). Each remote is asked for the names in
  hand alone, side by side (`StoreOps::branches_at`), and only the commits the
  store lacks are brought. Copies here that a remote has elsewhere are led there
  in a plan of their own, before the judging, since a deletion at a remote goes
  from where the copy stands. The copy of `W` at a remote that has no `W` goes in
  the deletion's plan.
- **The plan** (`src/deletion/planned.rs`). `Rule::takes` plans everything that
  goes here in every store, the record included where nothing stays and no
  remote is told. Each ref the judging read (`Home::stood`) is asked of the
  plan's `Snapshot`; where one stands elsewhere the branches are judged anew
  first, and a second such move refuses with nothing written.
- **The remotes** are what the plan has done afterwards, for the members first.
  The project's branch at its remote has a plan of its own after every
  member's has gone, since it says which members `W` has.
- **The record**, and the settings that name a remote other than the url's, go in
  a last plan once each remote has answered. Until then they are how a later run
  finds what is left.

A branch that belongs is **deleted** when:

1. every commit on it is reached by the branch it lands into or that branch's
   upstream (`landing_refs`, `Rule::landed_on`);
2. no live lock in any project pins a commit only it reaches
   (`weave::on_ref`), nothing lands into it and no other checkout is on it;
3. for the project branch, no published copy is an **open head**, a push branch
   holding commits the target does not reach and a change it does not carry
   (`Rule::carries_every_change`), which a pull request may be open against, and
   none of its member branches survive.

Otherwise it **survives** with a `Reason`: `Unlanded`, `Pinned`, `OpenHead`,
`Members`, `Dependents`, `CheckedOut`, `Unread` or `Unconfirmed` (a remote it has
a copy on did not answer, or did not take the delete). A push branch is deleted only with `--delete-remote`
(landed ones) or `--delete-remote-unlanded <repo>` (named, leased, with a
backup). A declared branch is never destroyed by rwv: `protected` lists the
live branches declaring it. The record of a deleted branch goes by the drop rule
([`records-branch.md`](./records-branch.md)).

## Backups

A backup is a ref rwv makes before any step that would leave a commit or an edit
unpreserved. It is `StoreOps::keep` (idempotent per tip, source and mark),
listed in `StoreView.kept.backups` and dropped by `StoreOps::drop_backup`, a
compare-and-swap against the tip the listing read (git:
`refs/rwv/backup/<branch>/<id>`, `src/git/backup.rs`). `RestorePointMark` says why it
exists and how long it lives:

| Mark | Made by | Lifetime |
|---|---|---|
| none | a destroy under consent, an edits backup | until `rwv restore-point drop`, or `prune` when redundant |
| `Rebased` | a rebase, before it rewrites a branch | dropped when the operation completes (unpublished branch) or when the republish replaces the push branch (published) |
| `Superseded` | a pruning fetch that found a remote-tracking branch rewritten | dropped with the branch, or once its push branch is present and the branch reaches nothing only the backup reaches |
| `Aborted` | `rwv abort`: the branch's one slot for the tip a reset moved it off | overwritten by the next abort that resets that branch; the earlier value stays in the VCS's own history of the slot |
| `AbortedWorkingCopy` | `rwv abort`: the checkout's one slot for the working copy it discarded | overwritten likewise |

A **savepoint** is not a backup: it is filed per ref the operation may move
(`SavepointKey`, `StoreOps::file_savepoints`), lasts
one operation and serves `abort`; a savepoint that outlives its record is
reported as `orphaned-starting-state` and converted to a backup by `rwv doctor --fix`
([`op-state.md`](./op-state.md)). The abort slots hold what abort discards;
abort attributes no tip to the operation (`GitVcs::keep_in_slot`).

## Branch discipline in the doctor

`rwv doctor`'s branch findings are judgments of the refs by this
page's rules and are documented under their own kinds in
`docs/reference/doctor-findings.md`; the kind is the key, not a section number
here.

## Pins

- `tests/source/branch_model_compile_fail_test.rs`: attached, tracking and found
  refs cannot be compared or spelled as strings, a witness or `DestroyProof`
  cannot be written by hand, a landed proof is reached only through the ancestry
  check, a delete without a proof or by name does not compile.
- `tests/source/destructive_ops_audit_test.rs` audits the primitives that move,
  attach or destroy a ref.
- `vcs::destroy` has two production callers: `Rule::apply`, and
  `undo_created` (`src/land.rs`), which `rwv abort` runs to delete a branch the
  aborted landing created, under a landed proof judged against the branches as
  the restore leaves them.
