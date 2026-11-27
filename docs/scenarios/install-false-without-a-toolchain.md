# Keep working on a host that cannot run an integration's install

## Intent

My host has the tool but cannot complete one install (a native dependency does
not build). I want membership changes, and every other verb, to go on working,
and the install left undone where I have said it is not mine to run here.

## Today

```transcript
$ git add package.json
$ git commit -q -m 'a package'
$ rwv lock --commit
target: project app (.rwv-active)
Wrote <sandbox>/ws/projects/app/rwv.lock
Committed rwv.lock
# this host has npm but cannot build a native dependency
$ rwv member add file://<sandbox>/second.git
target: project app (.rwv-active)
Added 'local/.tmp<id>/second' to manifest
gyp ERR! find Python: Python.h is missing
[warning] npm-workspaces: the install hook failed, and this verb went on without it: activate hook failed: npm install failed (exit exit status: 1); `rwv materialize` retries it once the host is ready, and `rwv integration set npm-workspaces install false` stops it running
Pinned 'local/.tmp<id>/second' at <sha>
Committed rwv.toml, rwv.lock, app.code-workspace, package.json
$ rwv integration set npm-workspaces install false
target: project app (.rwv-active)
[skipped] npm-workspaces: the install hook did not run (`install = false` in `[integrations.npm-workspaces]`); `rwv integration set npm-workspaces install true` turns it back on
Committed rwv.toml
Set install = false for the integration npm-workspaces
$ rwv materialize
[skipped] npm-workspaces: the install hook did not run (`install = false` in `[integrations.npm-workspaces]`); `rwv integration set npm-workspaces install true` turns it back on
$ rwv status
github/acme/lib          main    <sha>  lock: <sha>  [ok]
local/.tmp<id>/second  main    <sha>  lock: <sha>  [ok]

record: app main: declared
projects/app aligned for no branch

rwv status: projects/app: alignment project unaligned
choices:
  align members for the checked-out branch
    rwv update

rwv explain alignment
target: project app (.rwv-active)
# the host can build it now
$ rwv integration set npm-workspaces install true
target: project app (.rwv-active)
Committed rwv.toml
Set install = true for the integration npm-workspaces
```

## Target

Shipped: a failing install hook no longer fails a membership verb; the verb
warns, naming the error, `rwv materialize` to retry and the command that stops
the hook. `rwv integration set <integration> install false` is a standing
choice: no verb runs that integration's install, `rwv materialize` included,
each verb that would have run it prints a `[skipped]` line naming
`rwv integration set <integration> install true`, and that command turns it
back on. See [Skipped side effects](../reference/cli.md#skipped-side-effects).

## Gaps

None.
