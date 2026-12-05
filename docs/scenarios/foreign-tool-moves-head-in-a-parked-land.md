# Another tool moves HEAD while a landing is parked

## Intent

A landing stopped on a conflict. I resolved it with a tool other than git's
own rebase, which committed in the member. I want `rwv land --continue` to
finish only a landing that is still the one it parked, and to say what moved
if it is not.

## Today

```transcript
$ rwv workweave create --project app feat
workweave feat: <sandbox>/.workweaves/app--feat
rwv workweave create: files of 1 member(s): <placed>
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/.workweaves/app--feat/projects/app/app.code-workspace; run rwv -C <sandbox>/.workweaves/app--feat doctor --fix to regenerate
rwv workweave create: target-recorded: app--feat lands into main
$ git add s2.txt
$ git commit -q -m 'seat: s2'
$ rwv lock --commit
Wrote <sandbox>/.workweaves/app--feat/projects/app/rwv.lock
Committed rwv.lock
# main moves the same file
$ git add s2.txt
$ git commit -q -m 'main: s2'
$ rwv lock --commit
target: project app (.rwv-active)
Wrote <sandbox>/ws/projects/app/rwv.lock
Committed rwv.lock
$ rwv land --history linear
  (project): rebased; the tip it left, <sha>, is kept in the rebased restore point app--feat/rebased-<sha> while the operation runs
  github/acme/lib: rebased; the tip it left, <sha>, is kept in the rebased restore point app--feat/rebased-<sha> while the operation runs
rwv land: composing this workspace onto main (<sandbox>/ws)...
  github/acme/lib: Rebase in <sandbox>/.workweaves/app--feat/github/acme/lib hit a conflict; resolve and continue, or abort to roll back
Error: land hit conflicts in a member repo (see per-repo lines above).

To resolve the conflict:
  edit s2.txt in <sandbox>/.workweaves/app--feat/github/acme/lib, then mark them resolved:
    git -C <sandbox>/.workweaves/app--feat/github/acme/lib add -- s2.txt
then resume (repos already composed are left as they are):
rwv land --continue

If you'd rather roll everything back: `rwv abort`.

rwv explain op-parked
[exit 1]
# another tool resolves it: it abandons git's rebase, edits, and commits
$ git rebase --quit
$ git add s2.txt
$ git commit -q -m 'resolved elsewhere'
$ rwv status
land in progress (taking in the work, started <age> ago) at <sandbox>/.workweaves/app--feat
  resume with `rwv land --continue`; or `rwv abort` rolls it back whole, or names what stops it before anything moves
github/acme/lib  -       <sha>  lock: <sha>  [ahead]

record: app app--feat: feature onto main, a declared branch
projects/app aligned for app--feat
restore point projects/app  app--feat/rebased-<sha>  <sha>
restore point github/acme/lib  app--feat/rebased-<sha>  <sha>

rwv status: github/acme/lib: pin unpinned (the checkout's commit <sha> is 1 commit beyond the pin <sha>)
    <sha> resolved elsewhere
rwv status: github/acme/lib: alignment detached with unpushed commits
    <sha> resolved elsewhere
rwv land records these pins: github/acme/lib

rwv explain pin
rwv explain alignment
$ rwv land --continue
  (project): rebased; the tip it left, <sha>, is kept in the rebased restore point app--feat/rebased-<sha> while the operation runs
  github/acme/lib: rebased; the tip it left, <sha>, is kept in the rebased restore point app--feat/rebased-<sha> while the operation runs
continuing land (op <sha>, mid `replay`)
rwv land: composing this workspace onto main (<sandbox>/ws)...
Error: github/acme/lib: the checkout stands detached at <sha>, not on 'app--feat' at a tip holding <sha>, where the replay this land stopped on would have left it: something other than this land moved it, and composing it would land that in place of 'app--feat'. `rwv abort` puts every repo back as the land found it

rwv explain resume-contradicts-record
[exit 1]
```

## Target

Shipped: `--continue` refuses a member whose checkout is no longer where the
replay it parked would leave it, naming the repo, where the checkout stands
and the branch it expected, and `rwv abort` puts the branch back. See
[Recover from a sync conflict](../how-to/recover-from-sync-conflict.md).

## Gaps

None.
