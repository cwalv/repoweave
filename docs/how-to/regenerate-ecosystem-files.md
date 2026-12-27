# Regenerate ecosystem workspace files

Bring ecosystem workspace files (`Cargo.toml`, `package.json`, `pnpm-workspace.yaml`, `go.work`, `pyproject.toml`, `gita/`), weave-root symlinks, and tool install state (`node_modules/`, `.venv/`, `target/`) in line with `rwv.toml`:

```bash
rwv doctor --fix      # author or repair managed workspace files and symlinks
rwv materialize       # strip disabled integrations and run install hooks
```

## Which command does what

Repoweave separates authoring workspace config files, selecting the active project, and materializing tool state into distinct verbs:

| Task | Command | Works in |
|---|---|---|
| Mutate membership and automatically re-author managed files (install hooks run at the primary only) | `rwv member add`, `rwv member remove`, `rwv update --remote`, `rwv member set-role` | Primary weave or workweave |
| Re-author managed files after hand-editing `rwv.toml` (author a newly enabled integration), or repair missing weave-root symlinks | `rwv doctor --fix` | Primary weave or workweave |
| Strip artifacts from newly disabled integrations and run install hooks (`npm install`, `uv sync`, `cargo fetch`) | `rwv materialize` | Primary weave or workweave |
| Switch `.rwv-active`, re-point weave-root symlinks to `<project>`, and run install hooks (never authors files) | `rwv activate <project>` | Primary weave only |

## After a hand edit of `rwv.toml`

The authoring verbs (`rwv member add`, `rwv member remove`, `rwv update --remote`, `rwv member set-role`, `rwv integration set-enabled`, `rwv integration set`) update managed workspace files automatically: change an integration setting with `rwv integration set <name> <key> <value>` and enable or disable one with `rwv integration set-enabled <name> true|false`. A hand edit of `rwv.toml` is recoverable; after one, run:

```bash
rwv doctor --fix
```

`rwv doctor --fix` regenerates when `rwv doctor` reports something it can fix — a newly enabled integration's files missing, or managed content that differs from what `rwv.toml` implies. It updates the `rwv`-managed sections of hybrid files (`Cargo.toml`, `package.json`, `pnpm-workspace.yaml`, `go.work`, `pyproject.toml`, `<project>.code-workspace`) while preserving user-authored keys, rewrites the fully-owned `gita/` CSVs, runs the install hooks, and repairs any missing surfacing symlinks in the current workspace. A clean `rwv doctor` means `--fix` has nothing to do.

Three settings are not compared by `rwv doctor`, so `rwv doctor --fix` alone does not pick up a change to them: `cargo-workspace`'s `patch` mode with the default `patch-surface = "manifest"`, `workspace-package`, and a `patch-surface` switch back to `manifest`. Any authoring verb (`rwv member add`, `rwv member remove`, `rwv update --remote`, `rwv member set-role`) always re-applies them, because it re-authors unconditionally; otherwise the change lands only at the next `rwv doctor --fix` that regenerates for another reason.

After an integration is disabled (`rwv integration set-enabled <name> false`), run `rwv materialize` to strip the disabled integration's managed blocks or files and run install hooks:

```bash
rwv materialize
```

## After `rwv sync` or inside a workweave

`rwv activate` is refused inside a workweave because a workweave's project is fixed at creation, and the authoring verbs run no install hooks there; each says so with ``[skipped] core: the install hooks did not run (an authoring verb runs none inside a workweave); `rwv materialize` runs them``. To run integration install hooks inside a workweave (or at the primary weave without switching projects) after `rwv sync` brings in new membership or lock changes:

```bash
rwv materialize
```

Install hooks materialize current membership without advancing versions already pinned in ecosystem lockfiles.

## Resolve unaccepted drift on generated files

When an attested generated file (`Cargo.lock`) holds edits that `rwv` never wrote or accepted, `rwv materialize` stops and lists the drifted paths, and a `rwv doctor --fix` that would regenerate withholds the regeneration and names the same choice. Choose whether to overwrite the file from current inputs or accept the on-disk content:

```bash
rwv materialize --regenerate-drifted   # discard unaccepted edits for good and re-derive from inputs
rwv materialize --adopt-drifted        # record current on-disk content as accepted
```

What `--regenerate-drifted` discards is not saved by `rwv`; copy anything you want to keep before running it.

## Remove weave-root symlinks for undeclared filenames

Dropping a filename from `integrations.static-files.files` in `rwv.toml`, removing an ecosystem's last member repo, or uninstalling a `rustc-wrapper` binary withdraws a weave-root name. The symlink `rwv` surfaced there is removed by the next `rwv materialize` or `rwv doctor --fix`, which names it. A symlink at such a name that `rwv` did not make (one you made, or one an earlier `rwv` left before it recorded what it surfaced) is only reported, as a `surfacing` warning. Unlink those without touching the target files they point to:

```bash
rwv materialize --remove-undeclared-links
```

## Files that `rwv` never overwrites on its own

- **User-owned keys in hybrid files:** `rwv doctor --fix` and the authoring verbs only touch keys marked by `rwv`'s sentinel comments or metadata keys, leaving your custom `[profile.*]`, `scripts`, `replace`, or `[tool.ruff]` settings intact.
- **An uncommitted change of yours inside `rwv`'s part of a hybrid file:** a path you put into the marked `members` of `Cargo.toml` stays, and `rwv` names the line. The part takes no new member until you move the line out of it and run `rwv doctor --fix`; a crate inside a member repo is added with the [`members` setting](../reference/integrations/cargo-workspace.md#members-sub-path-config) instead.
- **Ecosystem lockfiles (`Cargo.lock`, `package-lock.json`, `pnpm-lock.yaml`, `uv.lock`, `go.work.sum`):** Updated by the ecosystem's own tool during install hooks (or when `go` commands run against `go.work`). A command that changes `rwv.toml` commits such a file where it ran the tool itself, over a file that was as committed or as `rwv` last wrote it; one that you or a build of yours changed stays uncommitted and is named.
- **Compiled native extensions (`maturin` / `PyO3`):** `uv sync` reacts to dependency resolution changes, not edits to `.rs` source files inside an already-installed package. See [uv-workspace: a compiled extension can go stale](../reference/integrations/uv-workspace.md#polyglot-cargouv-a-compiled-extension-can-go-stale) for the `maturin-import-hook` setup.

## Verify the result

Check that weave-root symlinks resolve and `rwv doctor` reports no drift:

```bash
ls -la | grep '\->'
rwv doctor
```

## Related

- [Add an integration](./add-an-integration.md) — enabling, configuring, or disabling integrations in `rwv.toml`
- [Switch projects](./switch-projects.md) — switching the active project with `rwv activate`
- [File ownership](../explanation/joints/file-ownership.md) — how authoring, surfacing, and materialization divide across verbs
- [Integrations reference](../reference/integrations/index.md) — per-integration managed files and install hooks
- [CLI reference — `rwv materialize`](../reference/cli.md#rwv-materialize-) — drift-consent and symlink-cleanup flags
