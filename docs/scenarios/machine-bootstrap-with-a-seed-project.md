# Machine bootstrap with a seed project

## Intent

A new machine needs a working environment from its first project: the weave
grows around that project instead of being set up beforehand.

## Today

```transcript
# a new machine: an empty directory and the project's address
$ rwv clone file://<sandbox>/project.git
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
# the project's own setup script, if it has one, is run by hand
$ rwv run project install
Error: unknown verb `run`: no core verb and no `rwv-run` on `$PATH`. rwv has no `run` verb: bootstrap a machine with `rwv clone` into a new directory, install the toolchains the project pins, and run the project's own setup script. Try `rwv --help` for the list of core verbs.

rwv explain unknown-verb
[exit 1]
```

## Target

One command grows the weave around a project and fetches its members at their
pins, and the project's setup, with the toolchains it needs, follows from what
the project declares, with nothing for the operator to remember.
[Bootstrap a machine around a project](../how-to/bootstrap-a-machine.md)
teaches what holds today: `rwv clone <url> <dir>`, toolchains from a surfaced
`.mise.toml`, and the project's own setup script run by hand.

## Gaps

- `fresh-machine-setup-after-clone`: `rwv clone <url> <dir>` grows the weave
  and fetches the members, but the project's setup script stays a step the
  operator reads from its README and runs by hand. `rwv run` is not a core
  verb: a runner for project commands belongs to a plugin named `rwv-run`.
