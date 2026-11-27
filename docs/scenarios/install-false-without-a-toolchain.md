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
[error: integration-failed] npm-workspaces: activate hook failed: npm install failed (exit exit status: 1)
Pinned 'local/.tmp<id>/second' at <sha>
Committed rwv.toml, rwv.lock, app.code-workspace, package.json
Error: rwv.toml was updated and the integration files were regenerated from it; only the install hooks did not complete

Caused by:
    activate: 1 integration activate-hook error(s); workspace may be partially activated — run `rwv doctor --fix` to repair symlinks and re-run install hooks
[exit 1]
$ rwv integration set npm-workspaces install false
target: project app (.rwv-active)
Error: `[integrations.npm-workspaces] install`: unknown key `install` in `[integrations.npm-workspaces]`, expected `enabled`

rwv explain unknown-integration-setting
[exit 1]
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
```

## Target

Setting `install = false` for an integration is a standing choice: no verb
runs that integration's install, each verb that would have run it says so and
how to turn it back on, and `rwv materialize` honors it like every other verb.

## Gaps

- `install-opt-out-per-integration`: a failing install hook fails the
  membership verb (exit 1) after the manifest, lock and generated files are
  committed, and the only standing way not to run it is `--no-materialize` on
  every invocation; an integration has no `install` setting to turn the hook
  off, so `rwv integration set` refuses the key.
