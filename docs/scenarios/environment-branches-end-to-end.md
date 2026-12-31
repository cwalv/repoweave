# Environment branches, end to end

## Intent

A machine class needs its own configuration of the same project: different
member pins, possibly different member content. I want to make it, work on
it, publish it and move between it and the default one.

## Today

```transcript
# a machine class gets a configuration of its own, kept as a standing branch
$ rwv branch create env-x
created env-x at <sha>: feature onto main, a declared branch
target-recorded: env-x lands into main
rwv branch create: done (1 repo(s) ready)
target: project app (.rwv-active)
$ rwv branch set-mode env-x declared
rwv branch set-mode: env-x: feature onto main, a declared branch -> declared
rwv branch set-mode: done (1 repo(s) ready)
target: project app (.rwv-active)
# work on the member for this class
$ git add env.txt
$ git commit -q -m 'env: a change for this machine class'
$ rwv status
github/acme/lib  main    <sha>  lock: <sha>  [ahead]

record: app env-x: declared
projects/app aligned for env-x

rwv status: github/acme/lib: pin unpinned (the checkout's commit <sha> is 1 commit beyond the pin <sha>)
    <sha> env: a change for this machine class
choices:
  record it: the lock, and `rwv.toml` as it stands
    rwv lock --commit
  keep them on this branch: give the member a branch of its own, and put the shared one back where something else holds it
    rwv member split-branch github/acme/lib
  pin it at a commit you choose on its declared branch
    rwv member pin github/acme/lib <sha> --commit
  take the incoming; yours is kept in a restore point
    rwv update --remote --reset-to-upstream github/acme/lib --commit

rwv explain pin
target: project app (.rwv-active)
# keep the change on this configuration
$ rwv member split-branch github/acme/lib
target: project app (.rwv-active)
Committed app.code-workspace, rwv.lock, rwv.toml
rwv member split-branch: github/acme/lib: branch main -> env-x
rwv member split-branch: github/acme/lib: 1 commit now on env-x; main back at <sha>
$ rwv push
rwv push: pushing github/acme/lib (env-x -> origin)
rwv push: pushed 1 member repo(s)
rwv push: publishing the record of env-x (origin)
rwv push: pushing project repo projects/app (env-x -> origin)
rwv push: done
target: project app (.rwv-active)
rwv push: github/acme/lib: member-changed branch: main -> env-x
    alignment follows the new entry; this push publishes it
next: pin it at a commit you choose on its declared branch: rwv member pin github/acme/lib <rev> --commit
rwv push: looking at the 2 commits of projects/app that origin doesn't have
rwv push: asking the remotes of projects/app, github/acme/lib what they have
# the default configuration does not carry it
$ rwv switch main
switched to main
rwv switch: done (1 repo(s) ready)
rwv switch: github/acme/lib: files <placed>
target: project app (.rwv-active)
$ rwv status
github/acme/lib  main    <sha>  lock: <sha>  [ok]

record: app main: declared
projects/app aligned for main
target: project app (.rwv-active)
$ rwv doctor
[warning: provenance/placement-disagreement] core: app: github/acme/lib: recorded at `github/acme/lib`, but its URL places at `local/.tmp<id>/github_acme_lib` under the canonical layout (report-only; to converge, run `rwv member place github/acme/lib`, which moves the checkout unless it is already there, re-keys the entry and carries its pin — a `reference` or `fork` role exempts this comparison)
target: project app (.rwv-active)
doctor: scanning 2 checkout(s) for drift...
$ rwv switch env-x
switched to env-x
rwv switch: done (1 repo(s) ready)
rwv switch: github/acme/lib: files <placed>
target: project app (.rwv-active)
$ rwv status
github/acme/lib  env-x   <sha>  lock: <sha>  [ok]

record: app env-x: declared
projects/app aligned for env-x
target: project app (.rwv-active)
```

## Target

Shipped: [Keep a change on the line](../how-to/maintain-a-release-line.md#keep-a-change-on-the-line)
teaches it, and the Today transcript above is its regression record.

## Gaps

None.
