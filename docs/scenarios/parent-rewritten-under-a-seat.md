# A parent rewritten under a seat

## Intent

I forked a seat from a parent workweave and committed there. The parent's
commits were then amended. I want my seat's own commits carried onto the
parent as it now stands, in one step, as an operation I can abort.

## Today

```transcript
$ rwv workweave create --project app parent
workweave parent: <sandbox>/.workweaves/app--parent
rwv workweave create: files of 1 member(s): <placed>
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/.workweaves/app--parent/projects/app/app.code-workspace; run rwv doctor --fix to regenerate
rwv workweave create: target-recorded: app--parent lands into main
$ git add parent.txt
$ git commit -q -m 'parent: first'
$ rwv lock --commit
Wrote <sandbox>/.workweaves/app--parent/projects/app/rwv.lock
Committed rwv.lock
$ rwv workweave create --project app seat
workweave seat: <sandbox>/.workweaves/app--seat
rwv workweave create: files of 1 member(s): <placed>
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/.workweaves/app--seat/projects/app/app.code-workspace; run rwv doctor --fix to regenerate
rwv workweave create: target-recorded: app--seat lands into app--parent
rwv workweave create: target-recorded: app--parent records no history, so a landing or sync that needs more than a fast-forward refuses; give `--history <h>` for one run, or main records none: record it there with `rwv branch set-history <h>`
$ git add seat.txt
$ git commit -q -m 'seat: mine'
$ rwv lock --commit
Wrote <sandbox>/.workweaves/app--seat/projects/app/rwv.lock
Committed rwv.lock
$ git add seat2.txt
$ git commit -q -m 'seat: unlocked'
# the parent amends its commit
$ git commit -q --amend -m 'parent: first, reworded'
$ rwv member pin github/acme/lib <sha> --commit
Wrote <sandbox>/.workweaves/app--parent/projects/app/rwv.lock
rwv member pin: github/acme/lib: pinned at <sha> (was <sha>)
rwv member pin: github/acme/lib: re-pinned <sha> to <sha>, by name
Committed rwv.lock
$ rwv sync --history linear
rwv sync: done (1 repo(s) ready)
rwv sync: github/acme/lib: its base <sha> is not on app--parent (<sha>), which was rewritten under it; carrying its 2 own commit(s) beyond that base onto <sha>
rwv sync: github/acme/lib: carried onto <sha> as <sha>
rwv sync: projects/app: rebased onto <sha>
rwv sync: delivered changes touch materialized inputs ((project): rwv.lock); run `rwv materialize` to bring the generated ecosystem state up to date
rwv sync: took in app--parent
$ git log --format=%s
seat: unlocked
seat: mine
parent: first, reworded
initial
```

## Target

Shipped: `rwv sync` under a rebasing setting carries the seat's own commits,
those beyond the newest commit the parent's locks pinned, onto the parent's
new tip, as an operation a conflict stops and `rwv abort` undoes. See
[Bring workweave work home](../how-to/bring-workweave-work-home.md#when-the-parent-was-rewritten-under-the-workweave).

## Gaps

None.
