# Environment branches, end to end

## Intent

A machine class needs its own configuration of the same project: different
member pins, possibly different member content. I want to make it, work on
it, publish it and move between it and the default one.

## Today

```transcript
# a machine class gets a configuration of its own, kept as a standing branch
$ rwv branch create env-x
created env-x at <sha>: feature onto main (as declared)
target-recorded: env-x lands into main
rwv branch create: done (1 repo(s) ready)
target: project app (.rwv-active)
$ rwv branch set-mode env-x declared
rwv branch set-mode: env-x is declared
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
  pin it at a commit you choose on its declared branch
    rwv member pin github/acme/lib <sha> --commit
  take the incoming; yours is kept in a backup
    rwv update --remote --reset-to-upstream github/acme/lib --commit

rwv explain pin
target: project app (.rwv-active)
$ rwv lock
target: project app (.rwv-active)
Wrote <sandbox>/ws/projects/app/rwv.lock
$ rwv lock --commit
target: project app (.rwv-active)
<sandbox>/ws/projects/app/rwv.lock is unchanged
Committed rwv.lock
$ rwv push
rwv push: pushing github/acme/lib (main -> origin)
rwv push: pushed 1 member repo(s)
rwv push: publishing the record of env-x (origin)
rwv push: pushing project repo projects/app (env-x -> origin)
rwv push: done
target: project app (.rwv-active)
$ rwv switch main
switched to main
rwv switch: done (1 repo(s) ready)
target: project app (.rwv-active)
$ rwv status
github/acme/lib  main    <sha>  lock: <sha>  [ahead]

record: app main: declared
projects/app aligned for main

rwv status: github/acme/lib: pin ahead (the checkout's commit <sha> is 1 commit beyond the pin <sha>)
choices:
  record it: the lock, and `rwv.toml` as it stands
    rwv lock --commit

rwv explain pin
target: project app (.rwv-active)
```

## Target

Branch verbs speak the model. Divergence is minted into a branch of the member
at the moment `rwv lock` finds it, a push follows the branch's own declared
counterpart, and switching between configurations moves each member from one
declared branch to the other without a refusal the operator types back.

## Gaps

- `environment-member-changes-stay-on-the-environment`: with a standing
  environment branch checked out, a commit made in a member lands on the
  member's own `main`, `rwv push` pushes that `main`, and switching back to
  `main` leaves the member ahead of the pin the default configuration
  records: the environment's change is on the default configuration's branch.
  No verb mints a member branch for it when `rwv lock` finds the divergence.
