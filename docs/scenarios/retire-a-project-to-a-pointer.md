# Retire a project to a pointer

## Intent

A project's life ends. Its record stays reachable and names where its work
went, and the weave stops carrying it.

## Today

```transcript
$ rwv init --history linear --no-activate successor
records branch started
Initialized project 'successor' at <sandbox>/ws/projects/successor
Committed .gitattributes, rwv.toml, successor.code-workspace
Next steps:
  rwv activate successor
  rwv member add <url>
  rwv workweave create <name>
$ rwv workweave create --project app feat
workweave feat: <sandbox>/.workweaves/app--feat
rwv workweave create: files of 1 member(s): <placed>
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/.workweaves/app--feat/projects/app/app.code-workspace; run rwv doctor --fix to regenerate
rwv workweave create: target-recorded: app--feat lands into main
# the project's life ends: it goes to `successor`
$ rwv retire app --to-project successor
Error: project `app` has workweaves standing, and a retired project has none: feat (<sandbox>/.workweaves/app--feat). Land or delete each first: `rwv workweave delete feat --project app`

rwv explain project-has-workweaves
[exit 1]
$ rwv workweave delete --project app feat
deleted github/acme/lib app--feat (local): landed on <sha>
deleted projects/app app--feat (local): landed on <sha>
dropped the record of app--feat
$ rwv retire app --to-project successor
rwv retire: committed the retirement of `app` in projects/app
rwv retire: removed <sandbox>/ws/github/acme/lib
rwv retire: project `app` is retired; its work continues at project `successor` (projects/successor)
$ git show -s --format=%s
retire app
$ rwv activate successor
rwv activate: successor is the active project
$ rwv activate app
Error: project `app` is retired: its work continues at project `successor` (projects/successor). Its history stays in <sandbox>/ws/projects/app, and <sandbox>/ws/projects/app/README.md says where its work went

rwv explain project-retired
[exit 1]
$ rwv doctor --all
target: project successor (.rwv-active)
doctor: scanning 2 checkout(s) for drift...
doctor: no findings
```

## Shipped

`rwv retire` is the one verb this scenario wished for; the transcript above
is its regression record. [Retire a project](../how-to/retire-a-project.md)
teaches it.
