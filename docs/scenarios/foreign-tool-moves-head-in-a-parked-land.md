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
rwv workweave create: files of 1 member(s): 1 reflinked, 0 hardlinked, 0 written
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/.workweaves/app--feat/projects/app/app.code-workspace; run rwv doctor --fix to regenerate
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
  (project): rebased; the tip it left, <sha>, is kept in the rebased backup app--feat/rebased-<sha> while the operation runs
  github/acme/lib: rebased; the tip it left, <sha>, is kept in the rebased backup app--feat/rebased-<sha> while the operation runs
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
land in progress (taking in the work, started <n>s ago) at <sandbox>/.workweaves/app--feat
  resume with `rwv land --continue`; or `rwv abort` rolls it back whole, or names what stops it before anything moves
github/acme/lib  -       <sha>  lock: <sha>  [ahead]

record: app app--feat: feature onto main (as declared)
projects/app aligned for app--feat
backup projects/app  app--feat/rebased-<sha>  <sha>
backup github/acme/lib  app--feat/rebased-<sha>  <sha>

rwv status: github/acme/lib: pin unpinned (the checkout's commit <sha> is 1 commit beyond the pin <sha>)
    <sha> resolved elsewhere
rwv status: github/acme/lib: alignment detached with unpushed commits
    <sha> resolved elsewhere
rwv land records these pins: github/acme/lib

rwv explain pin
rwv explain alignment
$ rwv land --continue
  (project): rebased; the tip it left, <sha>, is kept in the rebased backup app--feat/rebased-<sha> while the operation runs
  github/acme/lib: rebased; the tip it left, <sha>, is kept in the rebased backup app--feat/rebased-<sha> while the operation runs
  github/acme/lib: already holds what it would replay: the checkout is 1 commit ahead of the source lock entry, which it contains; the source's own checkout is equal to the source lock entry
  github/acme/lib: files 0 reflinked, 0 hardlinked, 1 written
  github/acme/lib: ff-advanced main to <sha>
  (project): ff-advanced main to <sha>
  github/acme/lib: files 1 reflinked, 0 hardlinked, 0 written
rwv land: github/acme/lib: files 0 reflinked, 0 hardlinked, 1 written
continuing land (op <sha>, mid `replay`)
rwv land: composing this workspace onto main (<sandbox>/ws)...
  (project): re-locked after composing onto main
rwv land: fast-forwarding main and its receiving branches in <sandbox>/ws...
rwv land: projects/app in <sandbox>/ws: push-branch ahead ('main' holds the landing, and its push branch does not)
next: publish it: rwv push --branch main

rwv explain push-branch
rwv land: done: main fast-forwarded to this workspace's tip
workweave feat remains at <sandbox>/.workweaves/app--feat; end it with: rwv workweave delete feat (or land with --retire)
```

## Target

`--continue` checks that each member is still in the replay rwv parked, refuses
naming what another tool committed or moved when it is not, and never reports
success with the seat's branch left behind the target.

## Gaps

- `continue-checks-the-replay-it-parked`: `rwv land --continue` does not check
  that the member is still in the replay it parked. Here another tool had
  abandoned the rebase and committed its own resolution, and the landing
  reported `done`, fast-forwarding `main` to that commit while the seat's own
  branch was left behind it.
