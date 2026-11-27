# Machine bootstrap with a seed project

## Intent

A new machine needs a working environment from its first project: the weave
grows around that project instead of being set up beforehand.

## Today

```transcript
# the project declares its setup script as an entry point
$ git add install.sh
$ git commit -q -m 'install script'
$ rwv entry-point set install -- sh install.sh
target: project app (.rwv-active)
Set the entry point `install` to run `sh install.sh`
Committed rwv.toml
$ git push -q origin HEAD:main
# a new machine: the project's address and a directory to grow the weave in
$ rwv clone file://<sandbox>/project.git new-machine
rwv clone: cloning project 'project'
[github/acme/lib] rwv clone: cloning github/acme/lib from file://<sandbox>/github_acme_lib.git (role: owned)
[github/acme/lib] rwv clone: cloned github/acme/lib onto main at <sha>
rwv clone: done (1 repo(s) ready)
records branch started
[warning: managed-file-missing] vscode-workspace: vscode-workspace managed file missing: <sandbox>/new-machine/projects/project/project.code-workspace; run rwv doctor --fix to regenerate
$ rwv status
github/acme/lib  main    <sha>  lock: <sha>  [ok]

record: project main: declared
projects/project aligned for main
target: project project (.rwv-active)
$ rwv run
install: sh install.sh
target: project project (.rwv-active)
$ rwv run install
installing project in new-machine
target: project project (.rwv-active)
```

## Target

Shipped: [Bootstrap a machine around a project](../how-to/bootstrap-a-machine.md)
teaches `rwv clone <url> <dir>` and a project's entry points under `rwv run`.
The Today transcript above is the regression record.

## Gaps

None.
