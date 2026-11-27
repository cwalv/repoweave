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
Error: unknown verb `run`: no core verb and no `rwv-run` on `$PATH`. Try `rwv --help` for the list of core verbs.

rwv explain unknown-verb
[exit 1]
```

## Target

One command bootstraps the workspace around a project and fetches its members
at their pins, and a project can declare named entry points that the operator
runs explicitly, never as a side effect of a fetch.

## Gaps

- `bootstrap-around-a-seed-project-and-named-entry-points`: `rwv clone` makes
  the workspace and fetches the members, but only from a project repository
  that already holds an `rwv.toml`; nothing folds creating the directory,
  initializing and fetching into one command around a project the machine
  already has, and a project cannot declare a named entry point (`rwv run`
  is not a verb), so its setup script stays a thing the operator remembers.
