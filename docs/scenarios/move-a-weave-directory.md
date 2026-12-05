# Move a weave directory

## Intent

I moved the directory that holds my weave to another place, or restored it
from a restore point there. I want every verb to keep working, and if something needs
repair, one verb that names and does it.

## Today

```transcript
$ rwv workweave create --project app feat
workweave feat: <sandbox>/.workweaves/app--feat
rwv workweave create: files of 1 member(s): <placed>
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/.workweaves/app--feat/projects/app/app.code-workspace; run rwv -C <sandbox>/.workweaves/app--feat doctor --fix to regenerate
rwv workweave create: target-recorded: app--feat lands into main
# the weave root moves: mv <sandbox>/ws <sandbox>/moved
$ rwv status
github/acme/lib  main    <sha>  lock: <sha>  [ok]

projects/app aligned for no branch

rwv status: projects/app: alignment project unaligned
choices:
  align members for the checked-out branch
    rwv update

rwv explain alignment
target: project app (.rwv-active)
rwv status: could not read the branch records of project app: <sandbox>/.workweaves/app--feat/projects/app is meant to be a checkout and its records do not read: VCS action (git: `git -C <sandbox>/.workweaves/app--feat/projects/app rev-parse --path-format=absolute --show-toplevel --git-dir --git-common-dir`) failed: <vcs said>
[exit 3]
$ rwv workweave list
target: project app (.rwv-active)
$ rwv status
Error: <sandbox>/.workweaves/app--feat/.rwv-workweave names primary: <sandbox>/ws, which is not a weave root. If the weave moved, run `rwv doctor --fix` from its new location; the primary's index names this workweave and `--fix` reattaches it. If the primary is gone, as it is for a workweave tree copied away from it, this tree cannot stand on its own: a workweave's checkouts are linked to the stores its primary holds. Its files are still here to copy from; for a weave of your own, run `rwv clone <the project's url>` in an empty directory.

rwv explain dangling-primary
[exit 1]
$ rwv doctor
[warning: workweave-tree-integrity/foreign-primary] core: <sandbox>/.workweaves/app--feat: marker `primary` (`<sandbox>/ws`) does not match this workspace; this workweave may have been copied from another machine, or this weave root moved and `rwv doctor --fix` carries it
[warning: provenance/placement-disagreement] core: app: github/acme/lib: recorded at `github/acme/lib`, but its URL places at `local/.tmp<id>/github_acme_lib` under the canonical layout (report-only; to converge, run `rwv member place github/acme/lib`, which moves the checkout unless it is already there, re-keys the entry and carries its pin — a `reference` or `fork` role exempts this comparison)
[warning: workweave-tree-integrity/stale-registry-entry] core: 1 stale-registry-entry finding — registered workweave path that no longer round-trips; `rwv doctor --fix` carries a workweave whose weave root moved and prunes the rest; per-item detail: `rwv doctor --json`
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/moved/projects/app/app.code-workspace; run rwv doctor --fix to regenerate
target: project app (.rwv-active)
doctor: scanning 2 checkout(s) for drift...
$ rwv doctor --fix
[fixed] core: the weave root moved from <sandbox>/ws: carried workweave `feat` of project `app` at <sandbox>/.workweaves/app--feat (2 checkout(s) reattached, 0 operation record(s) rewritten)
[warning: provenance] core: github/acme/lib of project `app` is at file://<sandbox>/github_acme_lib.git, outside the weave root that moved, so it stays; `rwv member set-url github/acme/lib <url>` re-points it
[fixed] core: regenerated integration content for project `app` (drift detected)
[warning: provenance/placement-disagreement] core: app: github/acme/lib: recorded at `github/acme/lib`, but its URL places at `local/.tmp<id>/github_acme_lib` under the canonical layout (report-only; to converge, first land and retire each workweave holding a linked checkout of it, which the move would strand, committing or setting aside its edits first (`app--feat`: `rwv -C <sandbox>/.workweaves/app--feat land --retire`); then run `rwv member place github/acme/lib`, which moves the checkout unless it is already there, re-keys the entry and carries its pin — a `reference` or `fork` role exempts this comparison)
target: project app (.rwv-active)
doctor: scanning 2 checkout(s) for drift...
$ rwv status
github/acme/lib  app--feat  <sha>  lock: <sha>  [ok]

record: app app--feat: feature onto main, a declared branch
projects/app aligned for app--feat
$ rwv workweave list
feat	<sandbox>/.workweaves/app--feat
target: project app (.rwv-active)
$ rwv doctor
[warning: provenance/placement-disagreement] core: app: github/acme/lib: recorded at `github/acme/lib`, but its URL places at `local/.tmp<id>/github_acme_lib` under the canonical layout (report-only; to converge, first land and retire each workweave holding a linked checkout of it, which the move would strand, committing or setting aside its edits first (`app--feat`: `rwv -C <sandbox>/.workweaves/app--feat land --retire`); then run `rwv member place github/acme/lib`, which moves the checkout unless it is already there, re-keys the entry and carries its pin — a `reference` or `fork` role exempts this comparison)
target: project app (.rwv-active)
doctor: scanning 2 checkout(s) for drift...
# the directory holding the weave and its workweaves moves: mv <sandbox> <sandbox>-moved
$ rwv doctor --fix
[fixed] core: the weave root moved from <sandbox>/moved: carried workweave `feat` of project `app` at <sandbox>/whole/.workweaves/app--feat (2 checkout(s) reattached, 0 operation record(s) rewritten)
[warning: provenance] core: github/acme/lib of project `app` is at file://<sandbox>/github_acme_lib.git, outside the weave root that moved, so it stays; `rwv member set-url github/acme/lib <url>` re-points it
[warning: provenance/placement-disagreement] core: app: github/acme/lib: recorded at `github/acme/lib`, but its URL places at `local/.tmp<id>/github_acme_lib` under the canonical layout (report-only; to converge, first land and retire each workweave holding a linked checkout of it, which the move would strand, committing or setting aside its edits first (`app--feat`: `rwv -C <sandbox>/whole/.workweaves/app--feat land --retire`); then run `rwv member place github/acme/lib`, which moves the checkout unless it is already there, re-keys the entry and carries its pin — a `reference` or `fork` role exempts this comparison)
target: project app (.rwv-active)
doctor: scanning 2 checkout(s) for drift...
$ rwv status
github/acme/lib  app--feat  <sha>  lock: <sha>  [ok]

record: app app--feat: feature onto main, a declared branch
projects/app aligned for app--feat
$ rwv doctor
[warning: provenance/placement-disagreement] core: app: github/acme/lib: recorded at `github/acme/lib`, but its URL places at `local/.tmp<id>/github_acme_lib` under the canonical layout (report-only; to converge, first land and retire each workweave holding a linked checkout of it, which the move would strand, committing or setting aside its edits first (`app--feat`: `rwv -C <sandbox>/whole/.workweaves/app--feat land --retire`); then run `rwv member place github/acme/lib`, which moves the checkout unless it is already there, re-keys the entry and carries its pin — a `reference` or `fork` role exempts this comparison)
target: project app (.rwv-active)
doctor: scanning 2 checkout(s) for drift...
```

## Target

Shipped: [Move a weave](../how-to/move-a-weave.md) teaches it, and the Today
transcript above is its regression record.

## Gaps

None.
