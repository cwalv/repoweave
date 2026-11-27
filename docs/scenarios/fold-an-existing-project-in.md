# Fold an existing project in

## Intent

A project that lives in another weave, or a clone I already have on disk,
becomes part of this weave without re-cloning: the local state is the point.

## Today

```transcript
# another weave holds a project and its member clone; I move them in by hand
$ rwv doctor --all
[warning: provenance/placement-disagreement] core: app: github/acme/lib: recorded at `github/acme/lib`, but its URL places at `local/.tmp<id>/github_acme_lib` under the canonical layout (report-only; to converge, run `rwv member place github/acme/lib`, which moves the checkout unless it is already there, re-keys the entry and carries its pin — a `reference` or `fork` role exempts this comparison)
[warning: provenance/placement-disagreement] core: hoarding: github/acme/hoard: recorded at `github/acme/hoard`, but its URL places at `local/.tmp<id>/github_acme_hoard` under the canonical layout (report-only; to converge, run `rwv member place github/acme/hoard`, which moves the checkout unless it is already there, re-keys the entry and carries its pin — a `reference` or `fork` role exempts this comparison)
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/ws/projects/app/app.code-workspace; run rwv doctor --fix to regenerate
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/ws/projects/hoarding/hoarding.code-workspace; run rwv doctor --fix to regenerate
target: project app (.rwv-active)
doctor: scanning 4 checkout(s) for drift...
$ rwv status --project hoarding
github/acme/hoard  main    <sha>  lock: <sha>  [ok]

record: hoarding main: declared
projects/hoarding aligned for no branch

rwv status: projects/hoarding: alignment project unaligned
choices:
  align members for the checked-out branch
    rwv update

rwv explain alignment
$ rwv activate hoarding
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/ws/projects/hoarding/hoarding.code-workspace; run rwv doctor --fix to regenerate
rwv activate: hoarding is the active project
$ rwv doctor --all
[warning: provenance/placement-disagreement] core: app: github/acme/lib: recorded at `github/acme/lib`, but its URL places at `local/.tmp<id>/github_acme_lib` under the canonical layout (report-only; to converge, run `rwv member place github/acme/lib`, which moves the checkout unless it is already there, re-keys the entry and carries its pin — a `reference` or `fork` role exempts this comparison)
[warning: provenance/placement-disagreement] core: hoarding: github/acme/hoard: recorded at `github/acme/hoard`, but its URL places at `local/.tmp<id>/github_acme_hoard` under the canonical layout (report-only; to converge, run `rwv member place github/acme/hoard`, which moves the checkout unless it is already there, re-keys the entry and carries its pin — a `reference` or `fork` role exempts this comparison)
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/ws/projects/app/app.code-workspace; run rwv doctor --fix to regenerate
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/ws/projects/hoarding/hoarding.code-workspace; run rwv doctor --fix to regenerate
target: project hoarding (.rwv-active)
doctor: scanning 4 checkout(s) for drift...
```

## Target

A verb adopts the project directory and its member clones into this weave's
pool as moves, refuses a member already in the pool at a different state
with one named resolution, and carries the project's workweaves along.

## Gaps

- `adopt-a-project-and-its-clones-from-another-weave`: there is no verb. The
  project directory and its member clones are moved by hand, `rwv doctor`
  then reports where the URLs place the clones and the files it would
  regenerate, a member already in the pool at a different state is not
  noticed until a verb meets it, and the incoming workweaves are not carried.
