# Bootstrap a machine around a project

A new machine needs a working environment from its first project. `rwv clone` grows the weave around that project in one command, and the project's own setup steps are entry points the operator runs by name.

## Clone the project into a new weave

```bash
rwv clone https://github.com/acme/app new-machine
```

`rwv clone <url> <dir>` creates `new-machine/`, makes it a weave, clones the project into `projects/app/` and every member at the commit `rwv.lock` pins, and makes `app` the active project. A directory that already holds anything is refused. A project the machine already holds is cloned from its path as a `file://` URL:

```bash
rwv clone file:///home/me/src/app new-machine
```

A repository with no `rwv.toml` yet is cloned with `--init-manifest`, which writes the skeleton manifest and commits it first; see [Create a project](./create-a-project.md).

## Declare the project's setup as an entry point

The project names the commands its operators run by hand, such as installing tools the build needs, under `[run.<name>]` in its `rwv.toml`. Declare one with:

```bash
rwv entry-point set install -- sh scripts/install.sh
```

Everything after `--` is the program and its arguments, run with no shell. The verb writes the entry and commits `rwv.toml`; publish it with the project as usual.

## Run it on the new machine

```bash
cd new-machine
rwv run            # lists the entry points
rwv run install    # runs one
```

The command runs in the project's directory with `RWV_WORKSPACE`, `RWV_PROJECT` and `RWV_VERSION` set, as a plugin's do, and `rwv run` exits with its status. Arguments after `--` are passed after the entry point's own: `rwv run install -- --verbose`.

No other verb runs an entry point: not `clone`, `update`, `pull`, `sync`, `activate` or `materialize`. An integration's install hook is the only thing activation runs.
