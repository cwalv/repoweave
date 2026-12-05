# Retire a project to a pointer

## Intent

A project's life ends. Its record stays reachable and names where its work
went, and the weave stops carrying it.

## Today

```transcript
$ rwv workweave create --project app feat
workweave feat: <sandbox>/.workweaves/app--feat
rwv workweave create: files of 1 member(s): <placed>
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/.workweaves/app--feat/projects/app/app.code-workspace; run rwv -C <sandbox>/.workweaves/app--feat doctor --fix to regenerate
rwv workweave create: target-recorded: app--feat lands into main
# the project's life ends: first its workweave
$ rwv workweave delete --project app feat
deleted github/acme/lib app--feat (local): landed on <sha>
deleted projects/app app--feat (local): landed on <sha>
dropped the record of app--feat
# then its members and what its integrations authored, one verb each
$ rwv integration set-enabled vscode-workspace false
target: project app (.rwv-active)
Committed rwv.toml
Set enabled = false for the integration vscode-workspace
$ rwv member remove github/acme/lib
target: project app (.rwv-active)
Committed rwv.toml, rwv.lock
Removed 'github/acme/lib' from manifest
The clone at '<sandbox>/ws/github/acme/lib' stays on disk, where `rwv doctor --all` reports it as orphaned-clone; `rwv member remove github/acme/lib --delete` removes it
$ git add README.md
$ git commit -q -m 'a pointer to the successor'
$ rwv status

record: app main: declared
projects/app aligned for no branch

rwv status: projects/app: alignment project unaligned
choices:
  align members for the checked-out branch
    rwv update

rwv explain alignment
target: project app (.rwv-active)
$ rwv doctor
target: project app (.rwv-active)
doctor: scanning 1 checkout(s) for drift...
doctor: no findings
```

## Target

One verb reduces the project to a pointer: it refuses while a workweave of it
stands, and otherwise removes the members, integrations and surfacing it
owned, leaving the history intact and a note naming the successors.

## Gaps

- `retiring-a-project-is-one-verb`: the reduction is a workweave delete, an
  integration turned off, a member removed (its clone left on disk as an
  orphan), and a README written and committed by hand; nothing refuses while a
  workweave stands or enforces what an archive of the project's tracker needs
  before its data is removed.
