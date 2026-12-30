# Integrations reference

Integrations translate between repoweave's multi-repo model (repos, projects, roles) and one ecosystem's workspace format (`package.json`, `go.work`, `Cargo.toml`, etc.).

For the conceptual frame, see the [workspace lens](../../explanation/lenses/workspace.md). For enabling/disabling integrations in `rwv.toml`, see [add an integration](../../how-to/add-an-integration.md). Integrations ship with `rwv`; to request a new one, open a [GitHub issue](https://github.com/cwalv/repoweave/issues).

## Built-in integrations

| Integration | Default enabled | Auto-detects | Manages / Generates | Install hook |
|---|---|---|---|---|
| [`npm-workspaces`](./npm-workspaces.md) | yes | member repos with `package.json` | `package.json` (hybrid), `package-lock.json` | `npm install` |
| [`pnpm-workspaces`](./pnpm-workspaces.md) | no | member repos with `package.json` | `pnpm-workspace.yaml` (hybrid), `pnpm-lock.yaml` | `pnpm install` |
| [`go-work`](./go-work.md) | yes | member repos with `go.mod` | `go.work` (hybrid); surfaces `go.work.sum` | — |
| [`uv-workspace`](./uv-workspace.md) | yes | member repos with `pyproject.toml` | `pyproject.toml` (hybrid), `uv.lock` | `uv sync` |
| [`cargo-workspace`](./cargo-workspace.md) | yes | member repos with `Cargo.toml` | `Cargo.toml` (hybrid), `Cargo.lock` | `cargo fetch` (seeded from the members' locks when no lock exists yet) |
| [`vscode-workspace`](./vscode-workspace.md) | yes | — (every project) | `{project}.code-workspace` (hybrid) | — |
| [`static-files`](./static-files.md) | no | n/a (configured explicitly) | surfaces declared files at the weave root | — |

`npm-workspaces` and `pnpm-workspaces` are rivals: both drive the member repos with a `package.json`, each with its own tool, lock and install, so at most one of them is enabled. `rwv integration set-enabled` refuses to enable one while the other is on (`rival-integrations-enabled`), naming `rwv integration swap`, which replaces one by the other in one commit.

## Hook points

Integration work is split across authoring, surfacing, install hooks, and inspection. The verbs below are the same for every integration.

- **Authoring** — merges managed keys into hybrid config files and writes fully-owned files in `projects/<project>/`. This is the *write path*. Run by the authoring verbs `rwv member add`, `rwv member remove`, `rwv update --remote`, and `rwv member set-role`, at the primary or in a workweave, by `rwv doctor --fix` when doctor reports something it can fix, and by `rwv init <name>` for the project it creates.
- **Surfacing** — creates the weave-root symlinks (`<file> -> projects/<project>/<file>`) for the files the project's integrations declare. Run by `rwv activate <project>` (primary only; it also switches `.rwv-active`), `rwv materialize` (primary or workweave; repairs missing links), `rwv workweave create`, the activation a `rwv clone` or `rwv update` performs, and the authoring verbs.
- **Install hooks** — run the ecosystem install command (`npm install`, `pnpm install`, `uv sync`, `cargo fetch`) to materialize the state implied by current membership and already-recorded pins. A lock file gains what new membership requires; an existing pinned version does not move. Advancing a dependency is done with the ecosystem's own update command, never by activation. `cargo-workspace`, `npm-workspaces`, `pnpm-workspaces` and `uv-workspace` take `locked`: with `locked = true` the hook installs only what the lock records (`cargo fetch --locked`, `npm ci`, `pnpm install --frozen-lockfile`, `uv sync --locked`) and never writes it, so a lock that no longer matches the members fails the hook, naming `rwv integration set <name> locked false`.
  - Run by `rwv materialize`, `rwv activate`, `rwv workweave create`, the activation a `rwv clone` or `rwv update` performs, and the authoring verbs at the primary.
  - `rwv member set-role`, `rwv member remove`, `rwv member move` and the `rwv integration` commands do not start `cargo` where their own change leaves everything it reads as it is and the commit has `Cargo.lock` as it stands: a role changed from `owned` to `dependency` is such a change, one to `reference` is not. A `Cargo.lock` that was out of date before stays so; `rwv doctor` names it as [`derived-state-stale`](../doctor-findings.md#derived-state-stale), and `rwv materialize` brings it up to date. `npm`, `pnpm` and `uv` are started by every such command, since `rwv doctor` cannot tell when their lock is out of date.
  - Run by `rwv doctor --fix` only when it regenerates.
  - Inside a workweave the authoring verbs run no hooks; run `rwv materialize` there.
  - `--no-materialize` skips them on every verb that runs them except `rwv materialize` and `rwv doctor --fix`, where running them is the point.
  - Before it runs `npm`, `pnpm` or `uv`, the hook checks that each member the workspace file lists has its checkout and its manifest; where one is missing the tool does not run, the lock stays as it was, and the hook fails naming the member. Bring the member back before you run `rwv doctor --fix`, which rewrites the workspace list without it.
  - A hook whose tool is not on `PATH` is skipped with a `tool-missing` warning naming `rwv materialize`, and the other hooks still run. A tool that runs and fails fails `rwv materialize`; any other verb prints a `[warning]` naming the integration and the tool's error, with `rwv materialize` to retry and `rwv integration set <name> install false` to stop the hook, and exits 0. An integration whose `install` is `false` runs no hook at any verb, `rwv materialize` included, and each verb that would have run it prints a `[skipped]` line naming `rwv integration set <name> install true`.
- **Check & verify** — read-only inspection. Per-integration checks cover tool availability, settings, and member compatibility; verify covers content drift in the files the integration manages. `rwv doctor` runs both. `rwv activate`, `rwv materialize`, `rwv workweave create`, and the activation a `rwv clone` or `rwv update` performs run both after their install hooks, printing each finding as a `[warning: <kind>]` line headed by the kind `rwv explain` and `rwv doctor --kind` take; a `rwv clone` or `rwv update` that activates nothing does not. Surfacing-link integrity at the weave root is checked by `rwv doctor` for every integration alike.

| Lifecycle event | Trigger | Weave-root symlinks | Project-dir config | Ecosystem lockfiles |
|---|---|---|---|---|
| **Authoring** | `rwv member add`, `rwv member remove`, `rwv update --remote`, `rwv member set-role`; `doctor --fix` when it regenerates | Refreshed for active project | Merges managed keys into hybrid files; writes fully-owned configs | Created/updated by install hook at the primary (unless `--no-materialize`); not inside a workweave |
| **Emptied membership** | Last matching member repo removed (or made `reference`) | Those `rwv` surfaced are removed by the next verb that surfaces the project; one made by hand is reported as `surfacing` until `rwv materialize --remove-undeclared-links` removes it | Strips marker-gated managed keys; deletes the file only if no user content remains. After a hand edit of `rwv.toml`, `rwv doctor` reports the leftover marked region as `managed-file-drift` until `rwv doctor --fix` strips it | Preserved (lockfiles are build products; delete manually if unwanted) |
| **Project switch** | `rwv activate <project>` | Replaces outgoing project's weave-root symlinks with incoming project's | Verify only on the incoming project; outgoing project's committed files in `projects/<old>/` are untouched | Updated by install hook for incoming project (unless `--no-materialize`) |
| **Workweave creation** | `rwv workweave create <name>` | Surfaced for the project | Verify only; nothing is authored | Updated by install hook in the new workweave (unless `--no-materialize`) |
| **Materialization** | `rwv materialize` | Repairs missing symlinks and removes the links `rwv` surfaced at names no longer declared; `--remove-undeclared-links` also removes ones made by hand | Strips disabled-integration regions | Updated by install hook, from the file as it stands, or from nothing with `--regenerate`; what was changed there kept as a restore point first; owned lockfiles of disabled integrations removed |
| **Workweave teardown** | `rwv workweave delete <name>` | Removed with workweave directory | Removed with workweave directory, as rwv wrote them; nothing is stripped first | Removed with workweave directory |

For the normative ownership contract (Axis 1 surfacing, Axis 2 content ownership, hybrid-merge invariants, and marker-gated generate-vs-verify dispatch), see [file-ownership](../../explanation/joints/file-ownership.md).

## Committed files and committability

Ecosystem files live in the project directory (symlinked to the weave or workweave root); no integration authors anything in a member checkout. Committability depends on content ownership:

- **Fully rwv-owned** files (ecosystem lockfiles) are rewritten in full by the ecosystem tool an
  install hook runs. They are safe to gitignore or whole-delete.
- **Hybrid** files (`Cargo.toml`, `pyproject.toml`, `pnpm-workspace.yaml`, `go.work`,
  `package.json`, `*.code-workspace`) are user-authored source that rwv manages a declared region
  within. They **must be committed** — user content (profiles, lints, overrides, replace
  directives) reaches another weave or workweave only because the file is committed. rwv merges its
  managed keys into the existing file; it never whole-writes it, and deletes it only when
  stripping leaves no user content.

Ecosystem lock files (`package-lock.json`, `pnpm-lock.yaml`, `uv.lock`, `go.work.sum`, `Cargo.lock`) are produced by the ecosystem tools and pin exact external-dependency versions — at the install step where the integration has an install hook, or whenever the tool itself runs where it has none (go-work has no hook; `go.work.sum` appears when Go tooling runs). Like other fully rwv-owned files, rwv does not mandate either policy: commit them for a checkout that's reproducible straight from the weave repo, or gitignore them to regenerate on the next `rwv activate` or `rwv materialize`.

Each lock file lands in the project directory. pnpm is told so in `pnpm-workspace.yaml` (`lockfileDir:`), and its lock is surfaced once it exists. Every other lock file is surfaced as a link that exists before the file does, so the tool's write lands there through it. A tool that renames its first lock over that link, or any tool run where the link is missing (after an `rm package-lock.json`, say), leaves a real file at the weave root instead. `rwv member add`, `rwv member remove`, `rwv update --remote`, `rwv member set-role`, `materialize` and `rwv doctor --fix` take that file into the project directory and restore the link, when the project's own copy is absent, identical, committed with no edit since (so version control can give it back), or, for a lock rwv records (`Cargo.lock`), still the generation it recorded; otherwise both are named and neither is touched. A gitignored lock is never committed, so one that differs from the root's is named unless rwv recorded it. `rwv activate` only names it.

Tool state directories (`node_modules/`, `.venv/`, `target/`) are gitignored and managed by the ecosystem tool, not by `rwv`.

## Configuration in `rwv.toml`

Integration config lives under an `integrations` key. Only overrides need to be listed — integrations not mentioned use their own defaults:

```toml
[integrations.npm-workspaces]
enabled = false

[integrations.pnpm-workspaces]
enabled = true

[integrations.go-work]
enabled = false

[integrations.static-files]
enabled = true
files = ["turbo.json", ".eslintrc.json"]
```

Each table accepts `enabled` plus the keys its integration reads. An integration with an install hook also accepts `install`, a boolean, default `true`, that `false` stops the hook; on one with no install hook there is nothing for it to stop, and it is an unknown key:

| Integration | Keys besides `enabled` |
|---|---|
| `npm-workspaces`, `pnpm-workspaces`, `uv-workspace` | `install`, `locked` |
| `cargo-workspace` | `install`, `locked`, `exclude`, `members`, `patch`, `patch-surface`, `workspace-package`, `rustc-wrapper` |
| `go-work` | `go-version` |
| `vscode-workspace` | `hide-dotfiles` |
| `static-files` | `files` |

An unknown key in one of these tables, a table naming an integration that does not exist, or an `enabled` or `install` that is not `true` or `false`, is refused when `rwv.toml` is parsed: every verb that reads the manifest exits 1 naming the key and its line, and the nearest accepted name when one is close, or the line of an `enabled` or `install` that is not `true` or `false` (`rwv status` and `rwv prime` skip the project with a warning instead, and `rwv each` names the manifest as why it has no repo to run in). `rwv doctor` reports an unknown key as `unparseable-project` `unknown key`; plain `rwv doctor --fix` leaves it, since it may be a newer rwv's, and `rwv doctor --fix --drop-unknown-keys` removes it, committing only that. A key whose value has the wrong type is reported by `rwv doctor` as `malformed-settings`, for every key above besides `enabled` and `install`, and it also stops every verb that runs install hooks from running them until it is corrected.

Changing `enabled` takes effect at the next authoring pass or `rwv doctor --fix` for a newly enabled integration, and at `rwv materialize` for a newly disabled one — see [add an integration](../../how-to/add-an-integration.md).

## Build orchestration

Build orchestration tools (Nx, Turborepo) add three capabilities on top of ecosystem workspace files:

| Capability | What it does | When you need it |
|---|---|---|
| Dependency-aware task ordering | Builds `protocol` before `web` because `web` imports from `protocol` | Multiple packages with interdependent build steps |
| Caching | Skips re-running tasks when inputs haven't changed | Slow builds, CI optimization |
| Affected analysis | Runs only packages changed since a base ref | Large workspaces |

These tools consume the same workspace structure that rwv integrations generate and surface. Adding `nx.json` or `turbo.json` requires zero restructuring — they discover packages from `package.json` workspaces, `go.work`, etc. Use the [`static-files`](./static-files.md) integration to place `turbo.json` or `nx.json` at the weave root.

For most projects, ecosystem workspace commands are sufficient without an orchestrator:

| Ecosystem | Cross-package command | Dependency ordering | Filtering |
|---|---|---|---|
| **npm** | `npm run test --workspaces` | No | `npm run test -w pkg-name` |
| **pnpm** | `pnpm -r run test` | Yes (topological) | `pnpm --filter @scope/*` |
| **Go** | `go test ./...` (with `go.work`) | Native | N/A |
| **Cargo** | `cargo test --workspace` | Yes | `cargo test -p my-crate` |
| **uv** | `uv run --all-packages pytest` | Yes | `uv run --package my-pkg pytest` |
