# Fold an existing project in

## Intent

A project that lives in another weave, or a clone I already have on disk,
becomes part of this weave without re-cloning: the local state is the point.

## Today

```transcript
# another weave holds a project, its member clone and a workweave of it
$ rwv workweave create --project hoarding w
workweave w: <other>/.workweaves/hoarding--w
rwv workweave create: files of 1 member(s): <placed>
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <other>/.workweaves/hoarding--w/projects/hoarding/hoarding.code-workspace; run rwv -C <other>/.workweaves/hoarding--w doctor --fix to regenerate
rwv workweave create: target-recorded: hoarding--w lands into main
$ rwv adopt <other>/ws/projects/hoarding
rwv adopt: github/acme/hoard: moved from <other>/ws/github/acme/hoard
rwv adopt: project hoarding: moved from <other>/ws/projects/hoarding
$ rwv status --project hoarding
github/acme/hoard  main    <sha>  lock: <sha>  [ok]

record: hoarding main: declared; landed into by hoarding--w
projects/hoarding aligned for no branch

rwv status: projects/hoarding: alignment project unaligned
choices:
  align members for the checked-out branch
    rwv update --project hoarding

rwv explain alignment
$ rwv workweave list --project hoarding
w	<other>/.workweaves/hoarding--w
$ rwv status
github/acme/hoard  hoarding--w  <sha>  lock: <sha>  [ok]

record: hoarding hoarding--w: feature onto main, a declared branch
projects/hoarding aligned for hoarding--w
$ rwv doctor --all
[warning: provenance/placement-disagreement] core: app: github/acme/lib: recorded at `github/acme/lib`, but its URL places at `local/.tmp<id>/github_acme_lib` under the canonical layout (report-only; to converge, run `rwv member place github/acme/lib`, which moves the checkout unless it is already there, re-keys the entry and carries its pin — a `reference` or `fork` role exempts this comparison)
[warning: provenance/placement-disagreement] core: hoarding: github/acme/hoard: recorded at `github/acme/hoard`, but its URL places at `local/.tmp<id>/github_acme_hoard` under the canonical layout (report-only; to converge, first land and retire each workweave holding a linked checkout of it, which the move would strand, committing or setting aside its edits first (`hoarding--w`: `rwv -C <other>/.workweaves/hoarding--w land --retire`); then run `rwv member place github/acme/hoard`, which moves the checkout unless it is already there, re-keys the entry and carries its pin — a `reference` or `fork` role exempts this comparison)
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/ws/projects/app/app.code-workspace; run rwv doctor --fix to regenerate
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/ws/projects/hoarding/hoarding.code-workspace; run rwv doctor --fix to regenerate
[warning: managed-file-missing] vscode-workspace: hoarding--w: vscode-workspace managed file missing: <other>/.workweaves/hoarding--w/projects/hoarding/hoarding.code-workspace; run rwv -C <other>/.workweaves/hoarding--w doctor --fix to regenerate
target: project app (.rwv-active)
doctor: scanning 6 checkout(s) for drift...
$ rwv doctor --all
doctor: no findings
```

## Target

Shipped: [Bring a project in from another weave](../how-to/adopt-a-project.md)
teaches `rwv adopt`, and the Today transcript above is its regression record.

## Gaps

None.
