# Bring workweave work home

Land a workweave's feature into the branch its record lands into (typically
`main`, checked out in the primary weave) and retire the workweave:

```bash
cd ../.workweaves/web-app--payments
rwv land --retire
```

`rwv land` reads the feature's record for its target, finds the workspace
that has the target checked out, and judges every refusal before anything
moves. Then:

1. **Relock and compose here.** Members with commits beyond the workweave's
   `rwv.lock` are relocked forward. Each member holding work its receiving
   branch lacks is rebased onto that branch's tip, and the project branch onto
   the target's tip — all in the workweave.
2. **Record the lock.** `rwv.lock` is recorded in the landing's one project
   commit: each composed member at its new tip, and a pin no member merge
   moved merged three ways against the merge base's lock.
3. **Fast-forward the target.** Where the target is checked out, each
   receiving branch and the target's project branch fast-forward to what was
   composed. That workspace then aligns, and the workweave's members follow
   the target's new pins.
4. **Retire on `--retire`.** The workweave's worktrees, the branches that
   belong to it by the deletion rule, and its directory are removed. The
   directory goes whole, with the ignored files in its checkouts, which are
   counted and the first few named. Beside the
   checkouts it holds what rwv made, what an integration generates there, and
   what the project declares disposable, and the `.DS_Store` files macOS writes;
   with any other entry, at the root, beside a
   member or in `projects/`, the landing is done and the workweave is left, its
   entries listed, with exit status `3`. Move what you want to keep and
   run the `rwv workweave delete` line it prints, or run that line with
   `--discard-unrecognized` to remove those entries, with no backup. For
   scratch every workweave of the project leaves at its root, such as a log
   directory, declare the paths once with `rwv workweave set-disposable
   <path>...` and the retire removes them unasked.

To land into another branch for one run, name it: `rwv land --target stable`.
The record is unchanged.

## Preview what will land

From inside the workweave, list the commits that will land relative to the weave branch they land onto (here `main`), or the diff from where each repo's pin meets your HEAD:

```bash
rwv log --against main            # commit listing per repo beyond main's pins
rwv log --against main --diff     # diff per repo from the merge-base of that pin and HEAD
```

Add `--json` for a machine-readable envelope. To read a workweave from outside it, address it with `-w`: `rwv -w web-app--payments log --against main`.

## Preconditions

- A target checked out nowhere lands as refs: it and each receiving branch
  move without a checkout, and a branch it declares beyond its pin refuses
  (`pin` `unpinned`), naming the `rwv workweave create` that opens a
  workspace on the target to record it in.
- A receiving branch checked out in a third workspace, such as the primary
  detached on the project with its members still on `main`, fast-forwards
  in place there; that checkout must be clean, and the workspace is leased
  to the landing while it runs.
- Every repo the landing moves, here and in the target's workspace, must be
  clean; under `--retire`, every checkout of the workweave, untracked files
  included.
- Under `--retire`, a submodule of a member or a clone somebody made inside the
  checkout stops nothing: where it holds edits, or commits no remote is
  confirmed to have, the landing is done and the workweave is left, with exit
  status `3`. Publish the work, or wait for the remote to answer, and run the
  `rwv workweave delete` line it prints; with `--discard-unpublished` that line
  asks no remote, lists what goes and keeps no restore point of it.
- In the target's workspace, a receiving branch holding commits its lock does
  not record, and no other lock or remote holds, refuses (`pin` `unpinned`).
  The refusal names the target's workspace and prints its choices addressed
  to it (`rwv -C <target workspace> lock --commit`), which run from where
  they are printed.
- The landing changes the target's member entries only where named: an
  entry the feature changed refuses (`target` `member changes`) until
  `rwv land --allow-member-change <repo>` names it.

## Keep the workweave or land in two steps

When you want to keep the workweave for follow-up work or inspect the parent before deleting:

```bash
cd ../.workweaves/web-app--payments
rwv land
rwv workweave delete payments   # when ready to clean up
```

## Land multiple workweaves serially

When two workweaves both have commits to land, land them one at a time. The second landing needs more than a fast-forward, so it takes in by how the target accepts landings: `rwv init --history` records that when a project is made, and a target that records none [records it first](#saying-how-the-target-accepts-landings), or takes `--history <setting>` on the `rwv sync` and `rwv land` below.

```bash
# 1. Land and retire ww1
cd ../.workweaves/web-app--ww1
rwv land --retire

# 2. Optionally take the target's new work into ww2 to test against it, then land and retire ww2
cd ../web-app--ww2
rwv sync
rwv land --retire
```

`rwv land` composes ww2's work onto the target's new tip by itself, so the `rwv sync` step is only for building and testing ww2 against ww1's landed work before it lands. It takes in the branch ww2's record lands into, by the target's `history` setting: under `linear` ww2's work is rebased onto the target's tip, under `merge` the target's work is merged in.

`rwv.lock` records the commit each member is pinned at on the branch. Across a landing rwv computes it from the member merges and never asks you to resolve it by hand; see [Lock as derived](../explanation/joints/lock-as-derived.md).

## When the parent was rewritten under the workweave

A workweave made inside another workweave lands into its parent. When the parent's own commits are rewritten after the child forked (amended, or rebased by its `rwv sync` or `rwv land`), the child's work no longer sits on the parent's history. The parent's rebase leaves the child where it stands and says so, with the count of commits the child holds of its own:

```text
  'web-app--payments-ui' is left where it stands, at /work/.workweaves/web-app--payments-ui: it holds 2 commit(s) of its own, which its next sync carries onto the new tip of 'web-app--payments' (`rwv sync --recurse` here, or `rwv sync` there)
```

A branch landing into the parent that is checked out nowhere and holds nothing of its own is carried along to the new tip instead.

Until the child takes the new tip in, its `rwv land` refuses as `pin` `off lineage`, offering `rwv sync`. Under `linear`, `rwv sync` in the child carries the child's own commits, those after the commit it took in from the parent when it was made or last synced, locked or not, onto the parent's new tip:

```
rwv sync --history linear
```

It prints the base it found and how many commits it carries. It is one operation: a conflict stops it for `rwv sync --continue`, and `rwv abort` puts the child back as it was. Under `merge` the sync refuses as `pin` `off lineage` instead, offering `rwv sync --reset-to-target <m>`.

To bring the whole tree up at once, run `rwv sync --recurse` in the parent: it takes in the parent's target, then syncs each workweave whose branch lands into one that did, a parent before its dependents. A workspace where an operation stands, or a checkout holds uncommitted edits, is reported before anything moves and skipped with everything beneath it; a dependent checked out nowhere that lacks its parent's tip is reported with the `rwv workweave create <name> --branch <branch>` that opens it. Each branch that did not take in its target is listed at the end, and the run exits `3`.

A sync pointed at another branch for one run (`rwv sync --target <T>`) that a dependent refuses prints `rwv sync --from <T>` beside the other choices: it merges `<T>` in, which rewrites nothing, so no dependent is left behind and the branch's record is unchanged.

### After the parent's `rwv land --retire`

The retire removes the parent's branch, so each branch that landed into it is recorded as landing into the branch the parent landed into, and the landing says so for each. The child then reports `target` `record changed` once: accept the new record there, then sync:

```bash
cd ../.workweaves/web-app--payments-ui
rwv update
rwv sync --history linear
```

### A child opened on an existing branch

A workweave opened with `rwv workweave create <name> --branch <existing>` records nothing it took in, since its own work may lie below its tip. A rebase of its parent refuses for it as `target` `dependent checked out elsewhere`, and the refusal's first choice is the child's own `rwv sync`, addressed to it with `-C`. That sync records what the child took in, even where it has nothing to take, and the parent's rebase then leaves the child where it stands.

## Building on another workweave's unlanded branch

To build on work another workweave has not landed, take its branch in for one run, from the workweave that builds on it:

```bash
rwv sync --target <b>
```

`<b>` is the other workweave's branch. Your branch's own record is unchanged. Rwv records what you took in, so that when `<b>` lands later, rewritten by a rebase that settled conflicts, your branch does not carry the old copies as its own.

Until `<b>` has landed in the branch yours lands into, a plain `rwv sync` that would replay those commits refuses as `pin` `taken for one run`, and so does `rwv land`. The refusal lists the commits and the ways on: land `<b>` first, take it in again with `rwv sync --target <b>`, merge the target in with `rwv sync --from <T>`, or put the branch on the target with `--reset-to-target`. Once `<b>` has landed there, a plain `rwv sync` carries only your own commits.

rwv sees only the landings its own verbs make in this weave. Where `<b>` landed some other way, say which:

- `rwv sync --taken-landed <b>`: `<b>` landed in the target by a way rwv did not see (squashed or rebase-merged on a host, or landed from another machine). The sync carries only your own commits and keeps the tip that held the rest in a restore point the output names.
- `rwv sync --taken-own <b>`, or `rwv land --taken-own <b>`: `<b>` was abandoned, or its work is yours now. What your branch shares with `<b>` becomes your branch's own work.

`rwv land --target <b>` lands into another weave branch for one run and is recorded the same way: once `<b>` has landed in your target, `rwv sync` carries only what you made since, and `rwv land` refuses as `pin` `off lineage` until it has.

## Saying how the target accepts landings

How a landing composes ww2's work onto a target that moved is the target's `history` setting, recorded in its own `rwv.toml`. Record it once, in a workspace on the target:

```bash
rwv branch set-history linear
```

| Setting | Step 1 behavior |
|---|---|
| `linear` | Replay CWD's unique commits onto the target's tip, producing linear history |
| `merge` | A merge commit whose first parent is the target's tip |
| `ff-only` | Refuse unless the target's tip is already in the feature; `rwv sync` rebases it there first |

A target that records nothing refuses a landing that needs more than a fast-forward (`history` `unset`); `rwv land --history linear` lands once without recording a setting. The refusal prints the setter addressed to the target's workspace (`rwv -C <target workspace> branch set-history <setting>`), so it runs from the workweave it is printed in.

## If `land` hits a conflict

If a replay or rebase hits a conflict during steps 1–3, `rwv land` stops before reaching `--retire`, keeps the workweave, and keeps its op record. Resolve the conflicted files in the named repo, mark them resolved (for git, `git add`), and resume from the workweave root — or roll both workspaces back to their pre-op state:

```bash
git -C <conflicted-repo> add <files>
rwv land --continue    # or: rwv abort
```

Do not re-pass `--retire` or `--history` with `--continue`; they are restored from the saved op record. See [Recover from a sync conflict](./recover-from-sync-conflict.md) for the step-by-step conflict resolution walkthrough.

## If `--retire` refuses to delete the workweave

`--retire` removes the workweave only when no checkout under it, a manifest member or not, holds uncommitted changes (`edits`) or a detached HEAD with commits no branch reaches (`alignment`). Both are judged before anything moves, so a refused `land --retire` has landed nothing. Commit or discard what the refusal names, and run it again:

```bash
git -C github/chatly/extra commit -am "keep this"   # the checkout the refusal names
rwv land --retire
```

## If the landing drops a member

A feature that removes a member (`rwv member remove <path>`) lands the removal. The primary's clone of the member stays where it is, whatever it holds, and `rwv land` exits `0`. The output names what the clone holds that is nowhere else, judged against its remotes as last fetched, and the command that deletes it:

```text
  github/example/some-lib: its clone is left at /work/weave/github/example/some-lib
    held nowhere else, as last fetched: 1 ignored file (.env); 1 hook (pre-commit); 1 edited file (README)
    to delete it: `rwv -C /work/weave member remove github/example/some-lib --delete`
```

`rwv sync` and `rwv pull` in the primary say the same of a member they drop. Where another project lists the member, the line names that project and gives no command.

Move out what you want to keep, then run the command. It deletes ignored files, hooks and edits hidden from the VCS without asking, and names them once they are gone. It refuses over the rest, as `rwv member remove --delete` always does (see [Add a repo](./add-a-repo.md#remove-a-repo)): commit or discard the edits, publish the commits, or, for a remote that is gone for good, add `--discard-unpublished`, which lists what no remote holds. A checkout another workweave still has of the member refuses too, with the workweave to delete first. To list the member again over the clone as it stands, run `rwv member add <url>`.

In a workweave, `rwv sync` removes the workweave's own checkout of a member the target dropped, and keeps one that holds uncommitted edits or commits nothing else has. It then exits `1`, and says why and which command removes the checkout later.

## If a delete or a retire was cut short

A `rwv workweave delete`, or `rwv land --retire`, killed partway leaves the workweave half removed. `rwv doctor` reports it as [`workweave-tree-integrity` `unfinished-delete`](../reference/doctor-findings.md#unfinished-delete), and a tree the removal had already moved aside as [`abandoned-trash`](../reference/doctor-findings.md#abandoned-trash). Each finding names its repair, and `rwv doctor --fix` runs both: it finishes the delete the finding names (`rwv workweave delete payments --project web-app`) and empties the trash.

```bash
rwv doctor --fix
```

The delete refuses, as it always does, where anything unlanded is at stake, and its refusal names what to do.

## If the workweave is left

`land` ends with `left: workweave <name>` and status `3` where the workweave holds something that goes nowhere with the landing: an untracked file in the project's repo, a log at its root, a repository somebody made in a checkout. The landing is done. Publish or move out what is named, then run the `rwv workweave delete` line it prints.

## If `--retire` leaves a branch behind

A branch of the workweave that has not landed on the branch the workweave's record lands into survives the retire. The workweave is gone, `land` exits with status `3`, and the output lists each branch and why (`unlanded`, `pinned`, `dependents`, `checked-out`, `open-head`, `members`, `unread`, `unconfirmed`). Land it, or delete it with `rwv branch delete <branch> --discard-unlanded`, which keeps its tip as a restore point first.

## Related

- [Recover from a sync conflict](./recover-from-sync-conflict.md) — resolving project or member-repo conflicts during `sync` or `land`
- [Resume or abort a mid-op sync](./resume-or-abort-mid-op-sync.md) — inspecting the op record, `--continue` rules, and `rwv abort` recovery
- [Workweave lifecycle](../explanation/joints/workweave-lifecycle.md) — creation, landing, and deletion contracts
- [Sync semantics](../explanation/joints/sync-semantics.md) — branch to branch, the target's history setting, phases and starting states
- [Workweave hierarchy](../explanation/joints/workweave-hierarchy.md) — the record that says where a branch lands, and the workweave a branch was created from as provenance
- [Lock as derived](../explanation/joints/lock-as-derived.md) — how `rwv.lock` is written from member HEADs and computed across a merge
