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
the key this verb changed, the files `rwv` wrote for it, and each file that the
change newly shows at the weave root and that no commit has yet (a `static-files`
entry's source file, for one). A value of the same key that you typed and did not
commit gives way to the one you name, and the output says so.

## Install hooks

At the primary the integrations' install hooks run once the files stand. The
commit comes after them and takes in the lock file each made. In a workweave, with
`--no-materialize`, or where no hook has work, there is only the commit. `cargo`
has none where the change leaves all it reads as it is and the commit has
`Cargo.lock` as it stands.

- A tool that fails is named with its error and with what the commit has of its
  lock file: the old one, or none. The setting is committed all the same.
- A lock file with an uncommitted change of yours is kept as a restore point, the
  tool goes on from it, and it stays out of the commit; the output has the two
  lines that commit it.
- A file the tool read that changed while it ran keeps its lock file out of the
  commit, named, with status 3.

## Exit codes

- `0` — the setting is committed, or `rwv.toml` had it already. A tool that failed
  or is not on `PATH` is named and does not change this.
- `3` — something stays as it is, named with why: a part of `rwv`'s that you
  changed, a file or link of yours where a link of `rwv`'s belongs, a file that
  nobody can say is `rwv`'s, or every generated file while a member's folder is
  missing. Also where the same key was set to something else while a tool ran:
  that stays, and nothing is committed.
- `1` — refused. Nothing was written, except where a hook of the project's refuses
  the commit after a tool ran: the change then stands in the files, and the output
  has the line that commits it.

A command killed before its commit leaves the setting in `rwv.toml` and the hooks
unfinished. The next `rwv` command there says so and names the line that does it:
the same command again. What you had not committed never gets into that commit.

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
