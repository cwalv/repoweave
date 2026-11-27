# rwv run

## Purpose

Run one of the project's named entry points: the command its `rwv.toml`
declares under `[run.<name>]`. Entry points are commands a project's operators
run by hand, such as a setup script. Only `rwv run` runs one; `clone`,
`update`, `pull`, `sync`, `activate` and `materialize` never do.

## Invocation

```
rwv run
rwv run <name> [-- <args>...]
rwv run --project <name> <entry-point>
```

- With no name it prints each entry point and its command, one per line, on
  stdout.
- The command runs with no shell, in the project's directory of the workspace
  the invocation resolves to, with `<args>` after its own arguments.
- Its environment carries `RWV_VERSION`, `RWV_WORKSPACE`, `RWV_PROJECT` and,
  in a workweave, `RWV_WORKWEAVE`, as a plugin's does.
- `rwv run` exits with the command's status; a command killed by a signal
  exits `128 + <signal>`.
- A name the project does not declare refuses (`undeclared-entry-point`),
  listing the names it declares.

## Examples

```bash
rwv run                     # list the entry points
rwv run install             # run [run.install]
rwv run test -- --verbose   # pass arguments after the entry point's own
```
