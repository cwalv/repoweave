# npm-workspaces

Merges a managed `workspaces` region into a project-level `package.json` listing every active member repo (excluding `reference` repos) that contains a `package.json`. For member repos that are themselves multi-package monorepos, the array is expanded with prefixed globs rather than a bare repo path — see [Multi-package repos](#multi-package-repos) below.

| | |
|---|---|
| Default enabled | yes |
| Auto-detects | member repos with `package.json` |
| Manages | `package.json` (hybrid merge) |
| Generates | `package-lock.json`, written by `npm install` ([commit policy](./index.md#committed-files-and-committability)) |
| Install hook | `npm install` |
| Rival | [`pnpm-workspaces`](./pnpm-workspaces.md) |

## Configuration

Enabled by default. It and `pnpm-workspaces` drive the same member repos, so the two cannot both be enabled: enabling either one while the other is on is refused (`rival-integrations-enabled`). The `[integrations.npm-workspaces]` table takes:

| Key | Type | Default | Effect |
|---|---|---|---|
| `enabled` | bool | `true` | Turns the integration on or off. |
| `install` | bool | `true` | Whether the install hook runs — see [Install hook](#install-hook). |
| `locked` | bool | `false` | The install hook runs `npm ci` and never writes `package-lock.json` — see [Install hook](#install-hook). |

## Managed and generated files

`rwv` manages only the workspace membership keys inside `projects/<project>/package.json`:

| Key | Ownership | Behavior |
|---|---|---|
| `workspaces` (array form) or `workspaces.packages` (object form) | `Author` | Updated on authoring verbs (`rwv member add`, `rwv member remove`, `rwv update --remote`, `rwv member set-role`, `rwv doctor --fix`) when `"x-repoweave"` is present or `workspaces` is absent. When `workspaces` is an object on disk, `rwv` owns only `workspaces.packages` and preserves sibling keys (`nohoist`, etc.). |
| `name` (`"<project>"`), `private` (`true`) | `DefaultOnly` | Seeded only when absent on a fresh file; never overwritten or stripped on deactivation. |
| `"x-repoweave": { "managed": true }` | Marker | Top-level JSON marker recording `rwv` ownership of the `workspaces` region. |

All other keys (`scripts`, `dependencies`, `devDependencies`, `engines`, `overrides`, etc.) are user-owned and preserved across authoring and deactivation passes.

```json
{
  "name": "web-app",
  "private": true,
  "workspaces": [
    "github/chatly/protocol",
    "github/chatly/server",
    "github/chatly/tools/packages/*"
  ],
  "x-repoweave": {
    "managed": true
  }
}
```

Written in `projects/<project>/package.json` and surfaced at the weave root via symlink. Committable. The corresponding `package-lock.json` and `node_modules/` are produced by `npm install` — `node_modules/` is gitignored tool state; `package-lock.json` is fully rwv-owned, and its commit-vs-gitignore status is the operator's choice — see [Committed files and committability](./index.md#committed-files-and-committability).

### Multi-package repos

npm does not support nested workspaces. If a member repo's root `package.json` declares its own `workspaces` key, listing the repo root in the weave-root `package.json` would orphan its sub-packages from the install and link graph.

repoweave detects this case and expands each such member repo into one entry per member glob, prefixed with the repo path:

- **Array form** — `"workspaces": ["packages/*", "./clients/ts"]` in `github/chatly/tools/package.json` produces:
  ```
  github/chatly/tools/packages/*
  github/chatly/tools/clients/ts
  ```
  Leading `./` in member globs is stripped during prefixing.

- **Object form** — `"workspaces": {"packages": ["packages/*"], "nohoist": [...]}` reads from `.packages`; only the `packages` array is used, and the same prefixing applies.

Member repos whose root `package.json` does **not** declare a `workspaces` key keep the single `<repo-path>` entry.

## Install hook

Runs `npm install` at the weave root to update `node_modules/` and `package-lock.json` ([commit policy](./index.md#committed-files-and-committability)). Which verbs run it, and how `--no-materialize` skips it, is the same for every integration: see [Hook points](./index.md#hook-points). With `npm` absent from `PATH` the hook is skipped with a `tool-missing` warning and the verb continues; a hook that runs and fails is reported as a warning and does not fail the verb, except `rwv materialize`. `rwv integration set npm-workspaces install false` stops the hook at every verb.

With `locked = true` the hook runs `npm ci`, which installs only what `package-lock.json` records and never writes it. A lock that no longer matches the members fails the hook with the tool's own message and a line naming the setting, and `package-lock.json` is left as it was; with no `package-lock.json` to install from the hook does not run and says so. `rwv integration set npm-workspaces locked false` lets `npm` write the lock again.

## Deactivation

Gated on the `"x-repoweave"` marker: strips `workspaces` (or `workspaces.packages`, pruning `workspaces` if empty) and `"x-repoweave"`, and deletes `package.json` only if no other keys remain. `name`, `private`, and all user-authored keys survive, so a file `rwv` seeded keeps `name` and `private`. An unmarked user-held `package.json` and its lockfile are left untouched. `node_modules/` is never removed.

- **Disabled** (`enabled = false`): `rwv integration set-enabled` strips, in the commit that sets the key (and `rwv materialize`, after a hand edit, strips and commits), the marked region, removes `package-lock.json`, and removes both weave-root links.
- **Last npm member removed**: the authoring verb strips the marked `workspaces` key on the same rule and leaves `package-lock.json` in place. The weave-root links `rwv` surfaced for those files are removed by the next verb that surfaces the project (`rwv materialize`, `rwv doctor --fix`), which names each one; a link you made yourself at such a name is only reported, and `rwv materialize --remove-undeclared-links` removes it.

## Diagnostics

Reported by `rwv doctor`. Verify rows also print as warnings on `rwv activate`, `rwv materialize`, `rwv workweave create` and the activation a `rwv clone` or `rwv update` performs; see [Hook points](./index.md#hook-points).

| Kind | Severity | Condition | Repair |
|---|---|---|---|
| [`tool-missing`](../doctor-findings.md#tool-missing) | warning | Member repos with `package.json` are present, but `npm` is not on `PATH`. | Install `npm`. |
| [`managed-file-missing`](../doctor-findings.md#managed-file-missing) | warning | `package.json` is absent while npm member repos are present. | `rwv doctor --fix` |
| [`managed-file-drift`](../doctor-findings.md#managed-file-drift) | warning | `"x-repoweave"` is present, but `workspaces` differs from what `rwv.toml` declares, or no npm member repos remain and the marked `workspaces` key is still there. | `rwv doctor --fix` |
| [`managed-file-user-held`](../doctor-findings.md#managed-file-user-held) | warning | `package.json` has a `workspaces` key without `"x-repoweave"`. `rwv` leaves the file untouched. | Add `"x-repoweave": { "managed": true }`, or remove `workspaces` to hand ownership to `rwv`. |
| [`disabled-integration-artifact`](../doctor-findings.md#disabled-integration-artifact) | warning | The integration is disabled, and the marked `package.json` region or `package-lock.json` is still on disk. | `rwv materialize` |

## Related

- [pnpm-workspaces](./pnpm-workspaces.md) — alternative for projects using pnpm
- [add an integration](../../how-to/add-an-integration.md) — switching ecosystems
