# A parent rewritten under a seat

## Intent

I forked a seat from a parent workweave and committed there. The parent's
commits were then amended. I want my seat's own commits carried onto the
parent as it now stands, in one step, as an operation I can abort.

## Today

```transcript
$ rwv workweave create --project app parent
workweave parent: <sandbox>/.workweaves/app--parent
rwv workweave create: files of 1 member(s): 1 reflinked, 0 hardlinked, 0 written
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/.workweaves/app--parent/projects/app/app.code-workspace; run rwv doctor --fix to regenerate
rwv workweave create: target-recorded: app--parent lands into main
$ git add parent.txt
$ git commit -q -m 'parent: first'
$ rwv lock --commit
Wrote <sandbox>/.workweaves/app--parent/projects/app/rwv.lock
Committed rwv.lock
$ rwv workweave create --project app seat
workweave seat: <sandbox>/.workweaves/app--seat
rwv workweave create: files of 1 member(s): 2 reflinked, 0 hardlinked, 0 written
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/.workweaves/app--seat/projects/app/app.code-workspace; run rwv doctor --fix to regenerate
rwv workweave create: target-recorded: app--seat lands into app--parent
rwv workweave create: target-recorded: app--parent records no history, so a landing or sync that needs more than a fast-forward refuses; give `--history <h>` for one run, or main records none: record it there with `rwv branch set-history <h>`
$ git add seat.txt
$ git commit -q -m 'seat: mine'
$ rwv lock --commit
Wrote <sandbox>/.workweaves/app--seat/projects/app/rwv.lock
Committed rwv.lock
# the parent amends its commit
$ git commit -q --amend -m 'parent: first, reworded'
$ rwv member pin github/acme/lib <sha> --commit
Wrote <sandbox>/.workweaves/app--parent/projects/app/rwv.lock
rwv member pin: github/acme/lib: pinned at <sha> (was <sha>)
rwv member pin: github/acme/lib: re-pinned <sha> to <sha>, by name
Committed rwv.lock
$ rwv sync
rwv sync: github/acme/lib: pin off lineage (its base <sha> is not on 'app--parent' (<sha>))
    patch-equivalent: <sha> matches <sha>; no match for <sha>
rwv sync: github/acme/lib: history unset (the target records no history for it)
rwv sync: projects/app: history unset (the target records no history for it)
choices:
  squashed, rebase-merged or on another lineage: reset yours to the target's here
    rwv sync --reset-to-target github/acme/lib
  declare a branch for it, or keep, restore or port the entry's value
    rwv member set-branch github/acme/lib app--parent
  for this run alone, say how `app--parent` accepts landings, as one of `linear`, `merge` or `ff-only`; nothing is recorded
    rerun with --history <h>
  record it for good where the chain `app--parent` lands into ends, on `main`; this does not unblock this run, which `--history` does, since `app--parent` takes the record in only by `rwv sync`
    rwv -C <sandbox>/ws branch set-history <h> --repo github/acme/lib
    rwv -C <sandbox>/ws branch set-history <h>

rwv explain pin
rwv explain history
[exit 1]
```

## Target

`rwv sync` in the seat finds that its recorded fork base is no longer on the
parent's history, replays the seat's own commits (those beyond that base) onto
the parent's tip as a resumable, abortable operation, and refuses only where
the base cannot be found.

## Gaps

- `sync-carries-own-commits-onto-a-rewritten-target`: no verb carries a seat's
  own commits across a rewritten parent; the ways through are a reset to the
  target followed by a cherry-pick of each commit from the backup, which
  fails for member commits never locked, or a rebase by hand.
