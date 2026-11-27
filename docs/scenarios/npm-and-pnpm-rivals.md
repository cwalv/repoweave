# Switch a JavaScript project from npm to pnpm

## Intent

A project's JavaScript members are driven by npm. I want pnpm to drive them
instead, and the files npm authored to give way to the files pnpm authors.

## Today

```transcript
# the member is a JavaScript package, and npm drives it
$ git add package.json
$ git commit -q -m 'a package'
$ rwv lock --commit
target: project app (.rwv-active)
Wrote <sandbox>/ws/projects/app/rwv.lock
Committed rwv.lock
# I want pnpm to drive it instead
$ rwv integration set-enabled pnpm-workspaces true --no-materialize
target: project app (.rwv-active)
Error: `pnpm-workspaces` cannot be enabled while `npm-workspaces` is: they drive the same members with different tools, each with its own lock and install. Turn `npm-workspaces` off first: `rwv integration set-enabled npm-workspaces false`

rwv explain rival-integrations-enabled
[exit 1]
$ rwv integration set-enabled npm-workspaces false --no-materialize
target: project app (.rwv-active)
Committed rwv.toml, app.code-workspace
Set enabled = false for the integration npm-workspaces
$ rwv integration set-enabled pnpm-workspaces true --no-materialize
target: project app (.rwv-active)
[skipped] core: the install hooks did not run (--no-materialize); `rwv materialize` runs them
Committed rwv.toml, pnpm-workspace.yaml
Set enabled = true for the integration pnpm-workspaces
```

## Target

One verb names the swap: it turns the incumbent off and the new tool on in one
commit, carrying each tool's managed files, and refuses only where a
member's own files would be lost.

## Gaps

- `switching-between-rival-integrations-takes-three-steps`: the refusal names
  the way through, turning the incumbent off first, but the swap is three
  verbs (the refused attempt, the incumbent off, the new tool on), and each
  commits on its own.
