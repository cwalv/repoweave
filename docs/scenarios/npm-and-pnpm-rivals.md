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
Error: `pnpm-workspaces` cannot be enabled while `npm-workspaces` is: they drive the same members with different tools, each with its own lock and install. Swap one for the other in one commit: `rwv integration swap npm-workspaces pnpm-workspaces`

rwv explain rival-integrations-enabled
[exit 1]
$ rwv integration swap npm-workspaces pnpm-workspaces --no-materialize
target: project app (.rwv-active)
[skipped] core: the install hooks did not run (--no-materialize); `rwv materialize` runs them
Committed rwv.toml, app.code-workspace, pnpm-workspace.yaml
Swapped the integration npm-workspaces for pnpm-workspaces
```

## Target

Shipped: `rwv integration swap` replaces the incumbent in one commit, as
[Add an integration](../how-to/add-an-integration.md#switch-ecosystems-npm--pnpm)
teaches.
