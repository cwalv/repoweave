# Recover from a sync conflict

When `rwv sync` or `rwv land` pauses on a merge or rebase conflict, resolve the conflicted files in the named repository, mark them resolved (for git, `git add`), and resume from the weave root with `--continue` (or roll back with `rwv abort`):

```bash
# 1. Edit conflicted files and stage them in the named repository
cd github/chatly/server
# edit conflicted files ...
git add <files>

# 2. Resume from the weave root where the sync started
cd ../../..
rwv sync --continue      # or: rwv land --continue
```

`rwv status` names the operation and marks each repository it stopped in (`[mid-rebase]`, for example), with the two commands that end it; see [Resume or abort a mid-op sync](./resume-or-abort-mid-op-sync.md#inspect-what-is-in-flight).

To abandon the sync instead and restore every repository in the involved workspaces to its pre-op starting state:

```bash
rwv abort
```

## Reading the conflict output

When a member-repo rebase or merge hits a textual conflict, `rwv sync` stops with one message naming the repo, the checkout and what it was taking in, the backend's hint up to marking the files resolved, and the two ways on:

```text
Error: rwv sync: the rebase of github/chatly/server onto main stopped on a conflict (src/lib.rs) at <workweave-root>/github/chatly/server.
  # edit conflicted files
  git -C <workweave-root>/github/chatly/server add -- <files>
then run `rwv sync --continue`, or `rwv abort` to put everything back as it was, keeping first as a restore point each edit and commit it would discard

rwv explain op-parked
```

`rwv land` stops the same way and prints a per-repo line, then a longer summary that names the verb that ran, each conflicted repo with its files filled in, and `rwv land --continue` and `rwv abort`:

```text
  github/chatly/server: Rebase in <workweave-root>/github/chatly/server hit a conflict; resolve and continue, or abort to roll back
Error: land hit conflicts in a member repo (see per-repo lines above).

To resolve the conflict:
  edit src/lib.rs in <workweave-root>/github/chatly/server, then mark them resolved:
    git -C <workweave-root>/github/chatly/server add -- src/lib.rs
then resume (repos already composed are left as they are):
rwv land --continue

If you'd rather roll everything back: `rwv abort`.

rwv explain op-parked
```

`--continue` reads all original parameters — the branch taken in or the target, `--history`, `--reset-to-target`, `--retire`, and any consent flags — from the saved op record. Do not pass the original flags again alongside `--continue`: every resumable verb (`rwv sync`, `rwv land`, `rwv pull`, `rwv update --remote`, `rwv cherry-pick`) refuses a flag of a fresh run there as `inapplicable-flag` (exit 1), naming the flag and its own `--continue`. What `--continue` does take is `--keep` (below), `--allow-conflict-markers <path>` (below), `--project`, which must name the project the op started for, and on `rwv land` `--json`, `--allow-member-change` (adding to the names the landing started with), `--discard-unlanded` and `--discard-unpublished`.

If you step through a multi-commit rebase manually (for git, `git rebase --continue`), the lock merge driver merges `rwv.lock` in each remaining pick; a pick whose pins it cannot settle stops with `rwv.lock` conflicted, which you resolve to either side, since `rwv` relocks afterwards. Once the manual rebase finishes, run `rwv sync --continue` (or `rwv land --continue`) so `rwv` regenerates `rwv.lock` and clears the op record.

Resolve with the VCS's own continue, or let `rwv`'s `--continue` run it. If another tool ends the stopped rebase or merge its own way while the operation is parked (it drops the rebase and commits a resolution, or moves the checkout elsewhere), `--continue` refuses rather than landing that commit: it names the repo, where its checkout now stands, and the branch and tip the operation's own resolution would have left. `rwv abort` then puts each branch back where the operation found it, leaving the checkout the other tool moved where it is, so neither side's work is lost.

## Common conflict cases

- **Project repo (`projects/<name>/`) conflict:** Two workspaces edited the same non-lock file in the project repo. (`rwv.lock` itself is recorded again once every repo has taken in.) Resolve the file in `projects/<name>/`, run `git add`, and resume with `--continue`. Until the operation ends, no verb that writes runs in its workspace or in a workspace it leases — the `rwv member` and `rwv branch` setters, `rwv lock`, `rwv update`, and a new `rwv sync`, `rwv land`, `rwv pull` or `rwv cherry-pick` refuse as `op-in-progress`. Only the verbs that read, `rwv doctor --fix`, the operation's own `--continue` and `rwv abort` run. The operation's own `--continue` writes the commit from what you staged; make the setting change after it, or `rwv abort`.
- **`rwv.toml` conflict:** git left regions of `rwv.toml` in conflict, and both sides changed an entry in them differently — one field of a member both sides hold, one key of an integration's table or of `[workweave]` both sides hold, a member or table one side added or removed, or one other top-level key such as `history`. What git merged outside those regions stands as git merged it, and an entry inside them only one side changed comes out with that side's value. The stop of `rwv sync`, `rwv land` or `rwv pull` lists each entry in conflict with the value on each side. `yours` is the side of the branch checked out in the project repo and `incoming` the side it takes in, under `merge` and `linear` history alike — where git's own `ours` and `theirs` swap during a replay, these do not:

  ```text
  rwv.toml entry github/chatly/server is in conflict:
    branch: "feat-a" in yours, "feat-b" incoming
  (yours: the side of the branch checked out in …; incoming: the side it takes in)
  to take one side for every entry in conflict, and write the merge of both sides, marked resolved:
    rwv sync --continue --keep yours
    rwv sync --continue --keep incoming
  or edit rwv.toml into what you mean, then mark it resolved:
    git -C … add -- rwv.toml
  ```

  `--continue --keep yours` or `--continue --keep incoming` takes that side's text in each region in conflict of the working file as git left it at the stop, sets each entry there only the other side changed to that side's value, and writes the result into `rwv.toml`, keeping the comments and layout outside the regions as git merged them. It then stages the file and goes on. Where no entry is in conflict — each side added a different member at the same place, say, so git conflicts only on where the lines go — the stop says so, and a bare `--continue` writes and stages the merge the same way; a `--keep` given there takes nothing and says so. A bare `--continue` with an entry in conflict refuses, listing it. Neither writes over an edit: once you have edited `rwv.toml` since the stop, both refuse, and the ways on are to finish it by hand and mark it resolved once it holds what you mean, then `--continue`, or `rwv abort`; run the operation again and it stops here afresh, where `--keep` takes a side again. A dependent branch the operation carries along stops on `rwv.toml` the same way, `yours` being the dependent's side. To mix the two sides, keep one, then run the setters for the entries you want otherwise once the operation has ended. Every command the stop prints carries `-C <workspace>` where you started the operation from outside its workspace, with `-w` or `-C`, so it acts on the stopped workspace from where you typed it.

  It writes only over `rwv.toml` as the stop left it, conflict markers and all, so it keeps no restore point of what it writes over: where you resolved `rwv.toml` by hand and did not stage it, `--continue` refuses and prints the `git add -- rwv.toml` that keeps your resolution, and a file that already declares the merge is staged as it stands. A hand edit staged with `git add` settles the whole file and is committed as staged. Verbs that write the project repo refuse at the stop: `rwv update` as `op-in-progress`, and `rwv member set-role` and `rwv lock --commit` as `edits` `commit mid-operation`, which prints the stop's own choices; the stop's own lines name the `--keep` continues.

  Under `linear` history each replayed commit that conflicts in `rwv.toml` stops on its own, and each stop takes its own `--continue`; an entry settled at one stop is asked again only where a later commit changes it again. Keeping incoming for every entry your commit changed leaves that commit with nothing of its own, and the replay drops it, as `git rebase` does.

  `rwv sync`, `rwv land` and `rwv pull` also check `rwv.toml` where the VCS merged its text with no conflict: a line merge of a file whose tables repeat the same lines can succeed with a wrong result, such as a setting moved to another member or a removed member back. Under `merge` history the merge is checked before it is committed: where the merged text parses and declares something other than the merge of both sides' values, the operation stops, listing each entry that differs; the working file holds the VCS's text merge, untouched, and the VCS holds `rwv.toml` as merged: the stop is rwv's own, and only a `--keep` settles it. Under `linear` history the replay runs as a plain rebase runs it, and once it has finished, the replayed tip's `rwv.toml` is compared with the merge of the values of the merge base, the commit replayed onto and your branch's tip before the replay; where they differ the operation stops as `edits` `replay differs`, listing each entry. The replayed tip is compared however the replay's own conflicts were resolved, by hand or by `--keep`. A dependent branch `rwv sync` or `rwv land` carries along gets the same comparison of its replayed tip: where it differs the dependent is not moved, and a line names it and the `rwv workweave create` that opens it, where `rwv sync` stops on its own tip.

  The comparison judges only entries at most one side changed. An entry both sides changed is the VCS's to merge or to conflict on, as with any file: where the VCS merged it with no conflict (each side added an element to one list, or your branch changed again an entry whose first change is already upstream), its text stands. Where the comparison stops for another entry, it also lists each entry both sides changed whose value the text merge holds as one side has it, with both sides' values, since a moved line may have carried the other side's value elsewhere.

  What is not checked: the commits a replay writes before its tip keep the VCS's text, as a plain rebase leaves them; a text that does not parse stops as `unparseable-project` `mid-operation` with no comparison; where your branch and the one it takes in have more than one merge base (each merged the other before), no one base is common to both and the VCS's merge stands unchecked; and a merge made by hand, or on a forge, is not checked. A landing judges the `rwv.toml` its replay left against the target whatever settled it, so a target entry a later replayed commit changed lands only once named with `--allow-member-change`.

  At either check stop rwv writes nothing to `rwv.toml`. At the merge check there are two ways on besides `rwv abort`:

  ```text
    keep the text merge as the VCS made it
      rwv sync --continue --keep text-merge
    or edit rwv.toml into what you mean, then take it as it stands in the working copy
      rwv sync --continue --keep working
  ```

  `--keep working` takes the file byte for byte: the commit holds `rwv.toml` as it stands in the working copy, and the working copy is left as it is. Where it does not parse, or breaks a rule `rwv.toml` is held to, `--keep working` refuses with the parser's error, naming the line, and changes nothing: the stop stands until you fix the file and type it again.

  A bare `--continue` refuses and prints the stop again, whatever you have marked resolved: marking `rwv.toml` resolved does not settle a check stop. `--keep text-merge` refuses once you have edited the working file, and points at `--keep working` to take your edit instead. If you conclude the merge with git directly (`git commit`) while the stop stands, the commit holds the text merge the check judged wrong, and the next `--continue` refuses, naming it: `--keep text-merge` keeps that commit as it is, or `rwv abort` puts everything back. At the replayed tip the ways on are `--keep text-merge` and an `rwv.toml` you edit and mark resolved, then the bare `--continue`; `--keep text-merge` there it keeps the tip's text as committed, leaving an edit not marked resolved in the checkout, uncommitted, and refuses where another `rwv.toml` is marked resolved, printing the `git restore --staged` that withdraws it. Typed at a stop the check did not make, it refuses, as `--keep yours` and `--keep incoming` refuse at a check stop. A file you mark resolved is taken whole and not judged again, where it parses; one that does not stops the bare `--continue` again with the parser's error, as any `rwv.toml` that does not parse does; marking the replayed tip's own `rwv.toml` resolved unchanged marks nothing. Once settled, the replayed tip is not judged again in that operation, whatever later stop it meets.

  `rwv cherry-pick` makes the same comparison for what it ports. It ports no `rwv.toml` entry change, reporting each one `not-ported` with the setter that makes it; make the setting change once the cherry-pick ends. It does port the `[integrations]` and `[workweave]` tables, and where both sides changed one and git merged its text with no conflict, that text is compared with the merge of both sides' values of the picked commit's parent, your branch's tip and the picked commit. Where it does not parse or differs, the pick stops with the VCS's text merge in place, untouched, listing what differs, and the ways on are those of the merge check: `rwv cherry-pick --continue --keep text-merge`, `--keep working` once you have edited `rwv.toml` into what you mean, or `rwv abort`. `--keep working` commits the file as it stands there, entries included: an entry you changed in it, or one git's text merge brought in from the picked commit, is committed as it reads, so edit out what you do not mean to commit first. Where git itself conflicted on `rwv.toml`, the stop holds your branch's tables instead, and you edit `rwv.toml` into what you mean, stage it with the printed `git add`, then `rwv cherry-pick --continue`. A staged `rwv.toml` that does not parse stops `--continue` as `unparseable-project` `mid-operation`, with the parser's error and the same ways on. Otherwise entries and the top-level `history` are never ported, so a wrong text merge of them is not compared; a table only one side changed is taken by value.
- **Member repo conflict:** A member repo's branch has a textual conflict against the incoming target revision. Resolve the conflicted files in that member checkout, run `git add`, and resume with `--continue`.
- **`rwv land --retire` conflict:** When `--retire` hits a conflict, the workweave is preserved so you can resolve it. After marking your fixes resolved, run bare `rwv land --continue` — `--retire` is remembered in the op record and runs automatically once the sync finishes.

For inspecting the in-flight op record, handling `foreign-tip` refusals during `rwv abort`, or finding the commits `rwv abort` kept as a restore point (`rwv restore-point list`), see [Resume or abort a mid-op sync](./resume-or-abort-mid-op-sync.md).

## Take in a project branch that diverged

`rwv pull` fast-forwards the project branch to its upstream. A branch that has diverged from it, each side holding commits the other lacks (a teammate pushed while you committed locally), is refused with nothing changed as `push-branch` `diverged`, and the refusal offers both ways through:

```text
rwv pull: projects/web-app: push-branch diverged (1 ahead, 1 behind)
choices:
  merge yours and the incoming, the incoming first (commits it dropped come back, unless only its rewrite held them)
    rwv pull --merge-upstream
  take the incoming; yours is kept in a restore point
    rwv pull --reset-to-upstream
```

Merge the two when both sides' commits are wanted:

```bash
rwv pull --merge-upstream
```

The merge's first parent is the upstream. Each member whose pin both sides changed under one declared branch merges the other side's pin into its branch, a member the merge drops is removed once every member has merged, and the project commit is written last, carrying the relock. A path both sides changed conflicts, except one a repo declares derived (`<path> merge=rwv-ours` in its attributes), which takes the upstream's version. A conflict stops the pull like any other: resolve it as [Reading the conflict output](#reading-the-conflict-output) shows, then resume with `rwv pull --continue`, or put everything back with `rwv abort`. Where each side only added different members, git still reports `rwv.toml` as conflicted, and the stop says `no entry is in conflict`: `rwv pull --continue` writes the merge of both sides, marked resolved.

Take the upstream's branch when yours is not wanted:

```bash
rwv pull --reset-to-upstream
```

The branch moves to its upstream and the tip it leaves is kept as a restore point, which [Recover work an abort, a delete or a reset discarded](./recover-discarded-work.md) reads back. It refuses where the checkout has uncommitted edits.

A member branch that diverged from its upstream is the same choice at `rwv update --remote`: `--merge-upstream` merges each acted-on member branch with its upstream, `--reset-to-upstream <repo>` moves the one it names to its upstream after keeping the tip it leaves in a restore point, and `rwv update --remote --continue` resumes a conflict it stopped on.

## Markers left in a staged file

`--continue` refuses while a staged file in a repo the operation stopped in still holds conflict-marker lines, and names each repo, path and line (`conflict-markers-left`). Marking a file resolved does not look at what it holds, so a resolution that kept the markers would be committed and, in a landing, carried into the target. Remove the marker lines, stage the file again and run `--continue`. A file that holds such lines on purpose is named with `--allow-conflict-markers <path>`, relative to its repo and repeated per path, which accepts those lines for that run.

## Related

- [Resume or abort a mid-op sync](./resume-or-abort-mid-op-sync.md) — inspecting mid-op state, `--continue` rules, and `rwv abort` recovery
- [Bring workweave work home](./bring-workweave-work-home.md) — landing workweave changes with `rwv land`
- [Sync semantics](../explanation/joints/sync-semantics.md) — phase ordering, lock exclusion, and starting state protocol
