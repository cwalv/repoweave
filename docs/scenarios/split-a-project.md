# Split a project in two

## Intent

One project becomes two: its members move to the new one, with their roles,
and each project's lock is re-recorded.

## Today

```transcript
# a second project to take the fork
$ rwv init tools --history linear
rwv init: skipping auto-activate (project 'app' already active); `rwv activate tools` selects it and runs its install hooks
records branch started
Initialized project 'tools' at <sandbox>/ws/projects/tools
Committed .gitattributes, rwv.lock, rwv.toml, tools.code-workspace
Next steps:
  rwv activate tools
  rwv member add <url>
  rwv workweave create <name>
# the move is one verb
$ rwv member move github/acme/util --to tools --project app
[skipped] core: the weave-root links were not refreshed (`tools` is not the project this weave root presents); `rwv activate tools` refreshes them
[skipped] core: the install hooks did not run (`tools` is not the project this weave root presents); `rwv activate tools` runs them
Committed rwv.toml, rwv.lock
Committed rwv.toml, rwv.lock, app.code-workspace
Moved 'github/acme/util' from project `app` to project `tools`
$ rwv status --project app
github/acme/lib  main    <sha>  lock: <sha>  [ok]

record: app main: declared
projects/app aligned for no branch

rwv status: projects/app: alignment project unaligned
choices:
  align members for the checked-out branch
    rwv update

rwv explain alignment
$ rwv status --project tools
github/acme/util  main    <sha>  lock: <sha>  [ok]

record: tools main: declared
projects/tools aligned for main

next: put back the weave-root links the project declares: rwv doctor --fix
$ rwv doctor --all
[warning: provenance/placement-disagreement] core: app: github/acme/lib: recorded at `github/acme/lib`, but its URL places at `local/.tmp<id>/github_acme_lib` under the canonical layout (report-only; to converge, run `rwv member place github/acme/lib`, which moves the checkout unless it is already there, re-keys the entry and carries its pin — a `reference` or `fork` role exempts this comparison)
[warning: surfacing] vscode-workspace: surfacing: `tools.code-workspace` is not surfaced (no symlink at `<sandbox>/ws/tools.code-workspace`; safe to --fix)
target: project app (.rwv-active)
doctor: scanning 4 checkout(s) for drift...
```

## Target

Shipped: [Move members between projects](../how-to/move-members-between-projects.md).
The transcript above is the regression record.
