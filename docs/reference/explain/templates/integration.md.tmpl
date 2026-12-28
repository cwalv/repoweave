# rwv integration

## Purpose

Change one key of an `[integrations.<name>]` table in the project's `rwv.toml`
without editing the file: turn an integration on or off, or set one of its
other keys. Each form commits its own change and nothing else the project repo
holds uncommitted, as the `rwv member` setters do.

## Invocation

```
rwv integration set-enabled <name> <true|false> [--project <name>] [--no-materialize]
rwv integration swap <from> <to> [--project <name>] [--no-materialize]
rwv integration set <name> <key> <value|--unset> [--project <name>] [--no-materialize]
```

- `<name>` is an integration as `[integrations.<name>]` names it: `npm-workspaces`,
  `pnpm-workspaces`, `go-work`, `uv-workspace`, `cargo-workspace`,
  `vscode-workspace` or `static-files`. A name no built-in integration has is
  refused (`unknown-integration-setting`), listing the accepted ones.
- `set-enabled` writes `enabled`. Turning an integration on authors the managed
  files it declares and commits them with the key. Turning one off strips what
  it authored (its marked regions, the whole files rwv wrote, its surfacing
  links) and commits the strip with the key. Turning one on beside an enabled
  rival is refused (`rival-integrations-enabled`); `rwv integration swap` is
  the move.
- `swap` turns the enabled `<from>` off and its rival `<to>` on in one commit,
  carrying the files each change authored and stripped. Two integrations that
  are not rivals, or two of which neither is on, are refused
  (`integration-swap-unavailable`).
- `set` writes any other key of the table. `<value>` is a TOML value, so a
  string is quoted and a list is bracketed (`'"sccache"'`, `'["turbo.json"]'`).
  A key the integration does not read, and a value that is not TOML, are
  refused (`unknown-integration-setting`); the refusal for a key lists the keys
  the integration takes. `enabled` is refused, naming `set-enabled`. `--unset`
  removes the key, whatever it holds, so the integration's default applies.
- The integrations with an install hook (`cargo-workspace`, `npm-workspaces`,
  `pnpm-workspaces` and `uv-workspace`) take `install`, a boolean that defaults
  to `true`; the others have no such key and `set` refuses it.
  `rwv integration set <name> install false` stops every verb running that
  integration's install hook, `rwv materialize` included; each verb that would
  have run it prints a `[skipped]` line naming `rwv integration set <name>
  install true`. A hook that runs and fails is reported at every verb but
  `rwv materialize` with `install false` as the way to stop it, and the verb
  exits `0`.
- A value `rwv.toml` already holds is not rewritten, but the generated files
  are regenerated, so a hand edit of the key is finished by re-running the
  verb.
- `--project <name>` operates on that project instead of the active one.
  `--no-materialize` skips the integration install hooks of the regeneration;
  `rwv materialize` runs them later.

Every other uncommitted edit to `rwv.toml` stays uncommitted: the commit holds
the key this verb changed, and the files that change newly surfaces (a
`static-files` entry's source file, for one).

## Examples

Turn the vscode-workspace integration on and author its file:

```
rwv integration set-enabled vscode-workspace true
```

Name the files static-files surfaces at the weave root:

```
rwv integration set static-files files '["turbo.json", ".eslintrc.json"]'
```

Stop an integration's install hook running, for a host that cannot build what
it installs:

```
rwv integration set uv-workspace install false
```

Swap an integration for its rival in one commit:

```
rwv integration swap npm-workspaces pnpm-workspaces
```

Turn an integration off and strip what it authored, in one commit:

```
rwv integration set-enabled npm-workspaces false
```
