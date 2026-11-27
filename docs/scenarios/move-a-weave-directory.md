# Move a weave directory

## Intent

I moved the directory that holds my weave to another place, or restored it
from a backup there. I want every verb to keep working, and if something needs
repair, one verb that names and does it.

## Today

```transcript
$ rwv workweave create --project app feat
workweave feat: <sandbox>/.workweaves/app--feat
rwv workweave create: files of 1 member(s): 1 reflinked, 0 hardlinked, 0 written
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/.workweaves/app--feat/projects/app/app.code-workspace; run rwv doctor --fix to regenerate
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
rwv status: could not read the branch records of project app: <sandbox>/.workweaves/app--feat/projects/app is meant to be a checkout and its records do not read: VCS action (git: `git -C <sandbox>/.workweaves/app--feat/projects/app rev-parse --path-format=absolute --show-toplevel --git-dir --git-common-dir`) failed: fatal: not a git repository: <sandbox>/ws/projects/app/.git/worktrees/app
$ rwv workweave list
target: project app (.rwv-active)
$ rwv status
Error: <sandbox>/.workweaves/app--feat/.rwv-workweave names primary: <sandbox>/ws, which is not a weave root. A copied or rsync'd workweave tree is the usual cause. Repair `primary:` to name the workspace this tree belongs to, or delete <sandbox>/.workweaves/app--feat/.rwv-workweave to adopt this tree as a standalone weave.

rwv explain dangling-primary
[exit 1]
$ rwv doctor
[warning: workweave-tree-integrity/foreign-primary] core: <sandbox>/.workweaves/app--feat: marker `primary` (`<sandbox>/ws`) does not match this workspace; this workweave may have been copied from another machine
[warning: provenance/placement-disagreement] core: app: github/acme/lib: recorded at `github/acme/lib`, but its URL places at `local/.tmp<id>/github_acme_lib` under the canonical layout (report-only; to converge, run `rwv member place github/acme/lib`, which moves the checkout unless it is already there, re-keys the entry and carries its pin — a `reference` or `fork` role exempts this comparison)
[warning: workweave-tree-integrity/stale-registry-entry] core: 1 stale-registry-entry finding — registered workweave path that no longer round-trips; `rwv doctor --fix` prunes them; per-item detail: `rwv doctor --json`
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/moved/projects/app/app.code-workspace; run rwv doctor --fix to regenerate
target: project app (.rwv-active)
doctor: scanning 2 checkout(s) for drift...
$ rwv doctor --fix
[fixed] core: pruned stale registry entry `feat` → <sandbox>/.workweaves/app--feat in project `app`
[fixed] core: regenerated integration content for project `app` (drift detected)
[warning: workweave-tree-integrity/foreign-primary] core: <sandbox>/.workweaves/app--feat: marker `primary` (`<sandbox>/ws`) does not match this workspace; this workweave may have been copied from another machine
[warning: provenance/placement-disagreement] core: app: github/acme/lib: recorded at `github/acme/lib`, but its URL places at `local/.tmp<id>/github_acme_lib` under the canonical layout (report-only; to converge, run `rwv member place github/acme/lib`, which moves the checkout unless it is already there, re-keys the entry and carries its pin — a `reference` or `fork` role exempts this comparison)
target: project app (.rwv-active)
doctor: scanning 2 checkout(s) for drift...
$ rwv status
Error: <sandbox>/.workweaves/app--feat/.rwv-workweave names primary: <sandbox>/ws, which is not a weave root. A copied or rsync'd workweave tree is the usual cause. Repair `primary:` to name the workspace this tree belongs to, or delete <sandbox>/.workweaves/app--feat/.rwv-workweave to adopt this tree as a standalone weave.

rwv explain dangling-primary
[exit 1]
```

## Target

Moving the weave root is either invisible, because rwv holds no absolute path
it could instead derive, or `rwv doctor` reports it once and `rwv doctor --fix`
converges every recorded path: each workweave's marker, the workweave index,
git's links in both directions, and the paths of any operation in progress.

## Gaps

- `moving-the-primary-root-is-not-repaired`: nothing converges the paths a
  moved primary weave root leaves behind; doctor repairs one workweave moved
  within its container and reports a workweave moved out of it, and nothing
  more.
