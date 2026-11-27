# Split a project in two

## Intent

One project becomes two: its members move to the new one, with their roles,
and each project's lock is re-recorded.

## Today

```transcript
# a second project to take the fork
$ rwv init tools --history linear
records branch started
Initialized project 'tools' at <sandbox>/ws/projects/tools
Committed .gitattributes, rwv.toml, tools.code-workspace
Next steps:
  rwv member add <url>
  rwv workweave create <name>
# the move is a remove from one project and an add to the other
$ rwv member remove github/acme/util --project app
[skipped] core: the weave-root links were not refreshed (`app` is not the project this weave root presents); `rwv activate app` refreshes them
[skipped] core: the install hooks did not run (`app` is not the project this weave root presents); `rwv activate app` runs them
Committed rwv.toml, rwv.lock, app.code-workspace
Removed 'github/acme/util' from manifest
The clone at '<sandbox>/ws/github/acme/util' stays on disk, where `rwv doctor --all` reports it as orphaned-clone; `rwv member remove github/acme/util --delete` removes it
$ rwv member add --adopt github/acme/util --role fork --project tools
Added 'github/acme/util' to manifest (url: file://<sandbox>/github_acme_util.git)
Pinned 'github/acme/util' at <sha>
Committed rwv.toml, rwv.lock
$ rwv status --project app
github/acme/lib  main    <sha>  lock: <sha>  [ok]

record: app main: declared
projects/app aligned for no branch

next: put back the weave-root links the project declares: rwv doctor --fix

rwv status: projects/app: alignment project unaligned
choices:
  align members for the checked-out branch
    rwv update

rwv explain alignment
$ rwv status --project tools
github/acme/util  main    <sha>  lock: <sha>  [ok]

record: tools main: declared
projects/tools aligned for main
$ rwv doctor --all
[warning: provenance/placement-disagreement] core: app: github/acme/lib: recorded at `github/acme/lib`, but its URL places at `local/.tmp<id>/github_acme_lib` under the canonical layout (report-only; to converge, run `rwv member place github/acme/lib`, which moves the checkout unless it is already there, re-keys the entry and carries its pin — a `reference` or `fork` role exempts this comparison)
[warning: surfacing] vscode-workspace: surfacing: `app.code-workspace` is not surfaced (no symlink at `<sandbox>/ws/app.code-workspace`; safe to --fix)
target: project tools (.rwv-active)
doctor: scanning 4 checkout(s) for drift...
```

## Target

A single verb moves a set of members between projects in one transaction,
keeping their roles and staging a paired commit in both project repos.

## Gaps

- `move-members-between-projects-in-one-transaction`: a member moves as a
  remove in one project and an add in the other, two commits that are not
  paired or savepointed together, with the shared clone left as an orphan
  between them and the weave root's links to refresh by hand.
