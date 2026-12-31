# Create a project

Initialize a new project repository under `projects/<name>/`, add member repositories, enable ecosystem integrations, and commit the initial manifest and lock:

```bash
mkdir -p ~/weave && cd ~/weave
rwv init web-app --history linear
rwv member add https://github.com/chatly/server.git
rwv member add https://github.com/chatly/client.git
rwv member add https://github.com/chatly/shared-types.git --role dependency
```

Run `rwv init` from an empty directory that is not inside another weave: it acts on the directory it runs in, and refuses inside a weave rather than writing into it.

`rwv init web-app --history linear` creates `projects/web-app/` as a git repository containing `rwv.toml`, `.gitattributes` (with `rwv.lock merge=rwv-lock`) and `web-app.code-workspace`, commits those and the `rwv.lock` it writes, four files in all, as its first commit, configures the lock merge driver in the repo's git config, and, when no project is active, activates `web-app` by writing `.rwv-active`. `--history` is required: it records in `rwv.toml` how a repo holding new work takes in when it lands (`linear` rebases, `merge` merges, `ff-only` refuses anything but a fast-forward), so the first landing does not stop to ask. In a weave with an active project, `init` leaves it selected and prints the `rwv activate <name>` that selects the new one; `--no-activate` does the same when none is active. Each `rwv member add` clones the repo, records it in `rwv.toml`, regenerates the integration files, and commits them together with `rwv.lock`, which pins the commit it cloned.

## Enable ecosystem integrations

By default, `cargo-workspace`, `npm-workspaces`, `go-work`, `uv-workspace`, and `vscode-workspace` are enabled. The first four act only when a member repo carries their marker (`Cargo.toml`, `package.json`, `go.mod`, `pyproject.toml`); `vscode-workspace` covers every member repo. `pnpm-workspaces` and `static-files` are opt-in in `projects/web-app/rwv.toml`, and you can set `enabled` to `true` or `false` on any integration with `rwv integration set-enabled`:

```bash
rwv integration set-enabled npm-workspaces false
rwv integration set-enabled pnpm-workspaces true
rwv integration set-enabled static-files true
rwv integration set static-files files '["justfile"]'
```

Each `rwv integration` setter commits its own change to `rwv.toml`, and turning an integration on authors the managed files it declares in the same commit. Turning one off strips what it authored, in the same commit. Surface the weave-root symlinks and run the install hooks with:

```bash
rwv materialize
```

`rwv doctor --fix` also authors files for an integration whose `enabled` was edited by hand; it does not remove a disabled integration's files, and says so. `rwv materialize` strips them and commits the strip, repairs the weave-root symlinks, and runs install hooks for the active project. An install hook whose tool is missing (`pnpm` here) prints a warning naming the tool and does not fail the command. `rwv member add`, `rwv member remove`, `rwv update --remote`, and `rwv member set-role` regenerate integration files as they change membership, and in the primary weave they also run install hooks.

## Commit and publish the project repository

`projects/web-app/` is an ordinary git repository, and everything above is already committed: `rwv init` committed `rwv.toml`, `.gitattributes` and the workspace file, and each `rwv member add` committed `rwv.lock`, `rwv.toml` and the integration files it regenerated. Record where it publishes and publish:

```bash
rwv member set-url projects/web-app https://github.com/chatly/web-app.git
rwv push
```

`rwv push` publishes the project repo to its url remote: the remote `rwv member set-url projects/<name>`, `rwv init --provider` or `rwv clone` recorded, else its only remote. With several remotes and none recorded, a branch that has no push remote of its own has no push target, and `rwv push` refuses it (`push-branch` `no push target`) before pushing anything; `rwv member set-url projects/<name> <url>` records one.

Teammates and CI can now clone and materialize the entire workspace with one command:

```bash
mkdir -p ~/weave && cd ~/weave
rwv clone https://github.com/chatly/web-app.git
```

A missing ecosystem tool does not fail the clone: the install hook that needs it is skipped with a `tool-missing` warning, and `rwv clone` exits 0 when every member sits at its pin. A member the lock does not pin, or pins at an unreachable commit, or that could not be cloned, makes it exit 3 instead. A CI job that needs every install hook to have run gates on it next:

```bash
rwv doctor --kind tool-missing
```

It exits non-zero while any enabled integration's tool is not on `PATH`, and 0 once each one is installed.

## Make an existing repository the project

A repository already at `projects/<name>/` that holds no `rwv.toml` is not overwritten: `rwv init <name>` refuses (`project-dir-occupied`), naming `--adopt-project-repo`. Run it with the flag to make that repository the project:

```bash
rwv init web-app --history linear --adopt-project-repo
```

It writes the skeleton `rwv.toml` and the `.gitattributes` line for the lock merge driver into the repository, commits them with the integration files on top of the repository's own history, leaves what you have not committed as it was, records the branch it is on, and activates the project. Then declare each member with `rwv member add --adopt <path> --role <role>` ([Adopt an existing clone or project](./add-a-repo.md#adopt-an-existing-clone-or-project)). A repository that already holds an `rwv.toml` is a project already, and the flag refuses it (`inapplicable-flag`). One without a commit is refused too (`repo-without-commits`): run the line that the refusal prints, which makes the first commit, and then the command again.

## Create a second project in the same weave

A single weave can host multiple projects under `projects/` that share canonical member clones under `github/` (`gitlab/`, `local/`):

From the weave root (or with `rwv -C <weave-root>` from anywhere else), run:

```bash
rwv init billing-service --history linear
rwv activate billing-service
rwv member add https://github.com/chatly/shared-types.git --role dependency
rwv member add https://github.com/chatly/billing.git
```

`rwv init billing-service --history linear` leaves `web-app` active, and prints the `rwv activate billing-service` that selects the new project; once `billing-service` is active, the `rwv member add` commands that follow write to its `rwv.toml`. Because `github/chatly/shared-types/` is already cloned in the weave, `rwv member add` reuses the existing canonical clone without re-downloading it, and warns that the clone is now shared between two projects. Switch between projects at the weave root with [`rwv activate`](./switch-projects.md) or open both simultaneously in separate [workweaves](./create-feature-workweave.md).

## Related

- [Add a repo to a project](./add-a-repo.md) — URL clones, `--new`, and brownfield adoption
- [Add an integration](./add-an-integration.md) — enabling and configuring ecosystem workspace files
- [Switch projects](./switch-projects.md) — switching `.rwv-active` vs. using workweaves
- [File formats reference](../reference/formats.md) — `rwv.toml` and `rwv.lock` schema
