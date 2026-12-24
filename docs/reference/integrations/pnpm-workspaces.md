# pnpm-workspaces

Merges a managed `packages:` list into a project-level `pnpm-workspace.yaml` listing every active member repo (excluding `reference` repos) that contains a `package.json`. For member repos that are themselves multi-package monorepos, the `packages:` list is expanded with prefixed globs rather than a bare repo path — see [Multi-package repos](#multi-package-repos) below.

| | |
|---|---|
| Default enabled | no (opt-in) |
| Auto-detects | member repos with `package.json` |
| Manages | `pnpm-workspace.yaml` (hybrid merge) |
| Generates | `pnpm-lock.yaml`, written by `pnpm install` in the project directory ([commit policy](./index.md#committed-files-and-committability)) |
| Install hook | `pnpm install`, with pnpm 10.6 or later |
| Rival | `npm-workspaces` |

## Configuration

Disabled by default. `npm-workspaces` drives the same member repos, so swap it for this one:

```bash
rwv integration swap npm-workspaces pnpm-workspaces
```

The `[integrations.pnpm-workspaces]` table takes:

| Key | Type | Default | Effect |
|---|---|---|---|
| `enabled` | bool | `true` | Turns the integration on or off. |
| `install` | bool | `true` | Whether the install hook runs — see [Install hook](#install-hook). |
| `locked` | bool | `false` | The install hook runs `pnpm install --frozen-lockfile` and never writes `pnpm-lock.yaml` — see [Install hook](#install-hook). |

The swap strips what `npm-workspaces` authored and authors `pnpm-workspace.yaml` in one commit; `rwv integration set-enabled pnpm-workspaces true` is refused (`rival-integrations-enabled`) while `npm-workspaces` is on — see [add an integration](../../how-to/add-an-integration.md#switch-ecosystems-npm--pnpm).

## Managed and generated files

`rwv` owns only the `# managed by repoweave`-marked block inside `projects/<project>/pnpm-workspace.yaml`: the `packages:` list, `lockfileDir:`, which names the project directory so that pnpm writes `pnpm-lock.yaml` there, and, only where the file has none, `virtualStoreDir:`, which keeps pnpm's store at `node_modules/.pnpm` so that a second install with nothing changed leaves `node_modules` alone. A `virtualStoreDir:` you set yourself stays yours: `rwv` neither overwrites it, reports it as drift, nor strips it. User-authored keys (`catalog:`, `catalogs:`, `overrides:`, `peerDependencyRules:`, `hoistPattern:`, `onlyBuiltDependencies:`, etc.) and comments outside the `packages:` block are preserved byte-for-byte across authoring and deactivation passes.

```yaml
# managed by repoweave
packages:
  - github/chatly/protocol
  - github/chatly/server
  - github/chatly/tools/packages/*
lockfileDir: projects/chatly
virtualStoreDir: node_modules/.pnpm
```

Written in `projects/<project>/pnpm-workspace.yaml` and surfaced at the weave root via symlink. Committable. A file whose `packages:` has no marker is the operator's whole: `rwv` adds neither key to it.

`pnpm install`, whether the hook runs it or you do at the weave root, writes `pnpm-lock.yaml` as a real file in `projects/<project>/`. pnpm refuses to write a lock file through a symlink, so the lock is never written at the weave root; once it exists, `rwv` surfaces it there as a link. pnpm keeps its install state beside the lock, in `projects/<project>/node_modules/`, which `rwv` keeps out of the project repo as per-weave state. A weave whose `node_modules` pnpm built before `virtualStoreDir:` was written asks once to remove and rebuild it: at a terminal pnpm asks, and without one it refuses, naming `CI=true`, and removes nothing. Run `pnpm install` at the weave root in a terminal, or with `CI=true` to let pnpm rebuild `node_modules` without asking, which also removes files you put by hand in the project's or a member's `node_modules`; every later run leaves it alone. `pnpm-lock.yaml` is fully rwv-owned, and its commit-vs-gitignore status is the operator's choice — see [Committed files and committability](./index.md#committed-files-and-committability).

### Multi-package repos

pnpm reads workspace member globs from `pnpm-workspace.yaml`'s `packages:` key — it does **not** use `package.json`'s `workspaces` key. A member repo that is itself a multi-package monorepo declares its own sub-packages in its own `pnpm-workspace.yaml` (a `packages:` sequence). Listing the repo root in the weave-root `pnpm-workspace.yaml` would orphan its sub-packages from pnpm's install and link graph.

repoweave detects this case: if a member repo's root contains a `pnpm-workspace.yaml` with a `packages:` list, the repo root is replaced by one entry per glob, prefixed with the repo path.

**Example** — `github/chatly/tools/pnpm-workspace.yaml` contains:

```yaml
packages:
  - packages/*
  - ./clients/ts
```

The weave-root `pnpm-workspace.yaml` emits:

```
github/chatly/tools/packages/*
github/chatly/tools/clients/ts
```

Leading `./` in member globs is stripped during prefixing.

Member repos without a `pnpm-workspace.yaml`, or whose `pnpm-workspace.yaml` has no `packages:` list, keep the single `<repo-path>` entry.

## Install hook

Runs `pnpm install` at the weave root to update `node_modules/` and `pnpm-lock.yaml` ([commit policy](./index.md#committed-files-and-committability)). Which verbs run it, and how `--no-materialize` skips it, is the same for every integration: see [Hook points](./index.md#hook-points). With `pnpm` absent from `PATH` the hook is skipped with a `tool-missing` warning and the verb continues; a hook that runs and fails is reported as a warning and does not fail the verb, except `rwv materialize`. A pnpm below 10.6 does not read `lockfileDir:` from `pnpm-workspace.yaml` and would write the lock at the weave root, so the hook fails before installing, naming the version it found. `rwv integration set pnpm-workspaces install false` stops the hook at every verb.

With `locked = true` the hook runs `pnpm install --frozen-lockfile`, which installs only what `pnpm-lock.yaml` records and never writes it. A lock that no longer matches the members fails the hook with the tool's own message and a line naming the setting, and `pnpm-lock.yaml` is left as it was; with no `pnpm-lock.yaml` to install from the hook does not run and says so. `rwv integration set pnpm-workspaces locked false` lets `pnpm` write the lock again.

While `npm-workspaces` is also enabled, the install hooks are not run and the verb is refused (`rival-integrations-enabled`); `rwv integration swap` replaces one by the other.

## Deactivation

Gated on the `# managed by repoweave` marker above `packages:`: strips the `packages:` block, `lockfileDir:`, a `virtualStoreDir:` still holding `node_modules/.pnpm`, and the marker comment while preserving `catalog:`, `overrides:`, and all other user-authored keys and comments. Deletes `pnpm-workspace.yaml` only when nothing user-authored remains. Unmarked `pnpm-workspace.yaml` files are left untouched, and `node_modules/` is never removed.

- **Disabled** (`enabled = false`): `rwv integration set-enabled` strips, in the commit that sets the key (and `rwv materialize`, after a hand edit, strips and commits), the marked block, removes `pnpm-lock.yaml`, and removes both weave-root links.
- **Last matching member removed**: the authoring verb strips the marked block on the same rule and leaves `pnpm-lock.yaml` in place. The weave-root links `rwv` surfaced for those files are removed by the next verb that surfaces the project (`rwv materialize`, `rwv doctor --fix`), which names each one; a link you made yourself at such a name is only reported, and `rwv materialize --remove-undeclared-links` removes it.

## Diagnostics

Reported by `rwv doctor`. Verify rows also print as warnings on `rwv activate`, `rwv materialize`, `rwv workweave create` and the activation a `rwv clone` or `rwv update` performs; see [Hook points](./index.md#hook-points).

| Kind | Severity | Condition | Repair |
|---|---|---|---|
| [`tool-missing`](../doctor-findings.md#tool-missing) | warning | Member repos with `package.json` are present, but `pnpm` is not on `PATH`. | Install `pnpm`. |
| [`managed-file-missing`](../doctor-findings.md#managed-file-missing) | warning | `pnpm-workspace.yaml` is absent while member repos with `package.json` are present. | `rwv doctor --fix` |
| [`managed-file-drift`](../doctor-findings.md#managed-file-drift) | warning | `# managed by repoweave` is present, but `packages:` differs from what `rwv.toml` declares, `lockfileDir:` does not name the project directory, there is no `virtualStoreDir:`, or no matching member repos remain and the marked block is still there. | `rwv doctor --fix` |
| [`config-rejected`](../doctor-findings.md#config-rejected) | error | `npm-workspaces` is enabled too. | `rwv integration set-enabled npm-workspaces false` |
| [`managed-file-user-held`](../doctor-findings.md#managed-file-user-held) | warning | `pnpm-workspace.yaml` has a `packages:` key without the `# managed by repoweave` marker. `rwv` leaves the file untouched. | Add `# managed by repoweave` above `packages:`, or remove `packages:` to hand ownership to `rwv`. |
| [`disabled-integration-artifact`](../doctor-findings.md#disabled-integration-artifact) | warning | The integration is disabled, and the marked `packages:` block or `pnpm-lock.yaml` is still on disk. | `rwv materialize` |

## Related

- [npm-workspaces](./npm-workspaces.md) — the default npm-ecosystem integration
- [add an integration](../../how-to/add-an-integration.md) — switching ecosystems
