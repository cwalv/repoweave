# Bootstrap a machine around a project

A new machine needs a working environment from its first project. `rwv clone` grows the weave around that project in one command. The project's toolchains and setup steps stay the project's own, kept in its repository where any machine that clones it finds them.

## Clone the project into a new weave

```bash
rwv clone https://github.com/acme/app new-machine
cd new-machine
```

`rwv clone <url> <dir>` creates `new-machine/`, makes it a weave, clones the project into `projects/app/` and every member at the commit `rwv.lock` pins, and makes `app` the active project. A directory that already holds anything is refused. A repository with no `rwv.toml` yet is cloned with `--init-manifest`, which writes the skeleton manifest and commits it first; see [Create a project](./create-a-project.md).

## Clone only some members

`--role` and `--repo` clone only the members they name, in the [selector grammar](../reference/cli.md#selector-grammar), and leave out the rest. A machine that builds the project but never reads its `reference` members clones the others:

```bash
rwv clone https://github.com/acme/app new-machine --role owned --role dependency
```

Nothing records the choice: the members left out are missing, and the next `rwv update` clones them. A selector that names no member is refused before anything is cloned, leaving nothing on disk.

## Install the project's toolchains

A project that pins its toolchains keeps a `.mise.toml` in its repository and surfaces it at the weave root with the `static-files` integration, set up once by whoever maintains the project:

```bash
rwv integration set-enabled static-files true
rwv integration set static-files files '[".mise.toml"]'
```

On the new machine, after the clone has activated the project, the file is at the weave root:

```bash
mise install
```

See [Adjacent tools](../adjacent-tools.md#mise--asdf--toolchain-versions) for mise and direnv.

## Run the project's setup script

Setup a project needs beyond its toolchains, such as generating local config or seeding a database, is a script in the project's repository, named in its README, and run from the project's directory:

```bash
./projects/app/scripts/setup.sh
```

rwv runs no project script itself: not on `clone`, `update`, `pull`, `sync`, `activate` or `materialize`. An integration's install hook is the only thing activation runs. A script that needs the weave's paths reads them from `rwv resolve` or `rwv status --json`.
