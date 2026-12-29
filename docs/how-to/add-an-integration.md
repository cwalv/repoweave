# Add an integration

Enable, configure, or disable an ecosystem integration with `rwv integration`, which writes `projects/<project>/rwv.toml` and commits its own change. Turning an integration on authors the managed files it declares in the same commit; turning one off deletes nothing, and `rwv materialize` cleans up:

```bash
rwv integration swap npm-workspaces pnpm-workspaces
rwv materialize       # run install hooks
```

`cargo-workspace`, `npm-workspaces`, `go-work`, and `uv-workspace` are enabled by default and act only when a member repo carries their manifest; `vscode-workspace` is enabled by default and authors its file for every project. `pnpm-workspaces` and `static-files` are opt-in. A misspelled integration name or key is refused by the verb (`unknown-integration-setting`), which lists the accepted names or keys. Another key of an integration's table is set with `rwv integration set <name> <key> <value>`, the value a TOML value: `rwv integration set cargo-workspace rustc-wrapper '"sccache"'`. See [Integrations reference](../reference/integrations/index.md) for the full list and per-integration settings. A hand edit of `rwv.toml` is recoverable: `rwv doctor --fix` authors the files of an integration whose `enabled` was edited by hand, and the verbs above converge whatever a hand edit left.

## Switch ecosystems (`npm` → `pnpm`)

Disable `npm-workspaces` and enable `pnpm-workspaces`. The two are rivals — both drive the members that carry a `package.json` — so enabling one while the other is on is refused (`rival-integrations-enabled`), naming the verb that swaps them in one commit:

```bash
rwv integration swap npm-workspaces pnpm-workspaces
```

The swap strips the `rwv`-managed `workspaces` block from `package.json` and removes `package-lock.json`, and authors `pnpm-workspace.yaml`, all in the one commit. It runs `pnpm install` too, and the commit has the `pnpm-lock.yaml` it makes; after a swap with `--no-materialize`, or with `pnpm` missing, run it yourself:

```bash
rm -rf node_modules
rwv materialize
```

If `pnpm` is not on `PATH`, `rwv materialize` finishes with a `tool-missing` warning instead of running `pnpm install`; install `pnpm` 10.6 or later and run `rwv materialize` again.

## Surface static files at the weave root

Use the `static-files` integration to symlink project-owned configuration files (`.eslintrc.json`, `turbo.json`, `nx.json`, `.mise.toml`, `.envrc`, `Makefile`, `justfile`) from `projects/<project>/` to the weave root:

```bash
rwv integration set-enabled static-files true
rwv integration set static-files files '["turbo.json", ".eslintrc.json", ".prettierrc", ".mise.toml"]'
```

Each listed file must exist in `projects/<project>/`; `rwv doctor` names any that do not. If you later remove a filename from `files`, the next `rwv materialize` removes the weave-root symlink `rwv` made for it. See [Static files integration reference](../reference/integrations/static-files.md) for worked examples.

## Remove a setting

`--unset` removes a key from the integration's table, so its default applies again, and commits the change:

```bash
rwv integration set cargo-workspace exclude --unset
```

A key the table does not hold is reported and nothing changes. `enabled` is not one of these keys: turn an integration off with `set-enabled`, as below. See [`rwv integration set`](../reference/cli.md#rwv-integration-set-name-key-value--unset).

## Disable a default-enabled integration

Turn it off. The setter strips the managed regions and generated files `rwv` authored for that integration, and commits the strip with the `rwv.toml` change:

```bash
rwv integration set-enabled npm-workspaces false
```

It prints one `[stripped] <integration>: disabled, took its part out of <file>, removed <file>` line per integration. What you changed in the lock file or inside `rwv`'s region is kept as a restore point first, and the output gives the line that brings it back. It strips `rwv`'s marked region out of each hybrid file and keeps your content, removes any lock file the integration generated, and removes the weave-root links; tool state such as `node_modules/` stays.

After a hand edit of `enabled` in `rwv.toml`, `rwv doctor` reports what is left as `disabled-integration-artifact`. `rwv lock --commit` strips it in the commit that takes in your `rwv.toml`; `rwv materialize` strips it and commits the strip; a file that held your own uncommitted edits besides `rwv`'s region keeps them, and its strip is left for your commit. `rwv doctor --fix` does not strip.

Explicit disabling is only needed for `vscode-workspace` or for an integration whose ecosystem files are present: the other default-enabled integrations do nothing for a project with no matching member (for example, `npm-workspaces` is a no-op when no member has a `package.json`).

## Related

- [Regenerate ecosystem workspace files](./regenerate-ecosystem-files.md) — when to use `rwv doctor --fix`, `rwv materialize`, and `rwv activate`
- [Integrations reference](../reference/integrations/index.md) — built-in integrations and hybrid file ownership
- [Static files integration reference](../reference/integrations/static-files.md) — surfacing top-level tool configs
- [File formats reference](../reference/formats.md) — `rwv.toml` `[integrations]` schema
