# rwv materialize

## Purpose

Run the integration install hooks (`npm install`, `uv sync`, `cargo fetch`,
etc.) for the project this checkout already presents, and nothing else.

**Hooks materialize; they never move a pin.** A hook's mandate is to make the
ecosystem state implied by *current membership plus the versions already
recorded* real on disk: a lock file gains what a new member requires, tool
state directories are brought up to what the lock says, and a version the lock
already pins stays where it is. Advancing a dependency is something you ask for
with the ecosystem's own update command (`cargo update`, `npm update`,
`uv lock --upgrade`) — never a side effect of a repoweave verb.

That guarantee is what makes this verb safe to run at any time, and safe to
name as the remedy after a `rwv sync` delivers changes.

### Why this is a separate verb

`rwv activate` does two things: it **selects** a project (writes
`.rwv-active`, moves the weave root's shared names) and it **materializes**
that project's ecosystem state. Only a primary can express selection, and only
for one project at a time — which is why `rwv activate` is refused inside a
workweave, where the project is fixed at creation.

Materialization has no such restriction. It is meaningful wherever the project
identity is already settled: in a workweave always, at a primary for the
project it currently presents. `rwv materialize` is that half on its own.

It takes **no project argument**. Naming a project would be a selection, and
selection is the one thing this verb does not do — `.rwv-active` is never read
as an instruction and never written.

`rwv activate --no-materialize` is the mirror image: select without
materializing. One word names the operation on both sides.

### What it touches

What it writes itself, steps 1 to 4, is written as one change, with at most one
commit in the project. A run that is killed did none of it or all of it, and
where it was cut short in between, the next `rwv` command ends it or takes it
back. The install hooks run after it, every time.

1. **Disabled-integration cleanup.** An integration turned off in `rwv.toml`
   implies the absence of what it authored, so this is where that absence is
   made real (see below).
2. **Files each weave makes for itself.** One that the project tracks, such as
   the `.cargo/config.toml` that holds `rustc-wrapper`, goes out of the commits,
   in the same commit as the cleanup; the file stays.
3. **Host-dependent settings.** A setting whose right value is a fact about
   this machine rather than about `rwv.toml` is brought to this host's
   answer: cargo-workspace's `rustc-wrapper` key is written where the wrapper
   is on `PATH` and stripped where it is not.
4. **Surfacing repair.** The weave root's symlinks onto the project's owned
   files are re-created if missing, scoped to this project's own files. A lock
   file that a tool wrote at the root in the place of its link is taken into the
   project, and the link comes back. The root's shared names are not moved — the
   root already presents this project, so there is nothing to move.
5. **Install hooks.** Each enabled integration's hook runs against the
   now-in-place symlinks. A hook whose tool is not on `PATH` is skipped with a
   `tool-missing` warning and the others still run; a hook that runs and
   fails fails this verb, which is the only verb a failed hook fails, and what
   steps 1 to 4 wrote stands. An integration whose `install` is `false` runs no
   hook and is reported as skipped.
6. **Report.** The integrations' checks and verification run against what
   the steps above left, and print as `[warning: <kind>]`
   lines — the same pass, worded the same way, as `rwv activate` and
   `rwv workweave create` run.

Beyond the host-dependent settings, it does **not** author managed content: it
does not rewrite integration workspace files to pick up `rwv.toml` changes. A
missing or drifted managed file is reported in step 6 as a warning naming
`rwv doctor --fix`, which is the verb that authors; a hook that cannot run
without one refuses and names the same verb.

### Removing what a disabled integration left

Disabling an integration withdraws the justification for its content, not the
content. `rwv doctor` reports every artifact still on disk under
`disabled-integration-artifact`, names this verb, and has no `--fix` arm for it
— turning an integration off must not put deletion one flag away. This
verb is that deletion, said in as many words:

- a **marked region** in a file you co-own is stripped out; everything else in
  the file stays, and the file itself survives unless nothing was left in it;
- a file rwv wrote **whole** is removed, along with its entry in the
  accepted-generation record;
- the weave-root symlinks that surfaced them are unlinked.

Where you changed the region or the whole file since rwv last wrote it, what stands
there is kept as a restore point first, and the output gives the line that brings it
back. A file git ignores goes without one. Where neither the committed `rwv.toml` nor
rwv's own record says that rwv wrote it, it stays; so does an ignored file that you
changed since, where the integration was off in the commit before. The output names
what stays and why, and the run ends with status 3.

Each removal is printed as it happens. Nothing you authored is touched:
attribution runs off rwv's own ownership marker, so a hand-authored workspace
file — and the lock beside it — is never named or removed. Re-enabling the
integration and running `rwv doctor --fix` regenerates everything except the
ecosystem lock, whose next generation belongs to the ecosystem tool.

### Re-deriving state whose inputs moved

rwv records the digests of the inputs each generation read — the project
manifest and `rwv.lock` — beside the digest of what it produced. When those
inputs have moved since, `rwv doctor` reports the generated file as
`derived-state-stale` and names this verb; running it re-derives the state and
records the inputs the new generation read.

An attestation for a file nothing enabled here generates any more is dropped
rather than carried: rwv will not redo that derivation, so it stops vouching for
the result. The file itself is left alone.

### A lock file that was changed

Each hook goes on from the lock file as it stands, so a version you or a tool
pinned there stays where the ecosystem's tool keeps it. Where the file is
neither as committed nor as rwv's last run of the tool left it, its text is
kept as a restore point first, and where the tool then changes it, the output
gives the line that brings the text back. rwv leaves such a file out of its own
commits until you commit it. A lock file git ignores is kept nowhere.

`rwv materialize --regenerate` has each tool write its lock file from nothing
instead, for the integrations whose hooks run. What was changed there is kept
first in the same way.

Every verb that runs the hooks asks the same and goes on the same way:
`rwv activate`, the `rwv member` and `rwv integration` verbs that change the
manifest, `rwv update --remote`, `rwv doctor --fix`, `rwv init` and `rwv clone`.

## Links at names the project no longer declares

The weave root surfaces what the active project declares. Drop a name from
`rwv.toml` — or change a setting that stops an integration declaring one — and
the link stays: every candidate set rwv builds comes from the *current*
declarations, so a name that left them is in none of them.

`rwv doctor` reports each such link with the path it resolves to. It does not
repair it, and `rwv doctor --fix` will not either: on disk rwv cannot tell its
own leftover from a link you made by hand at the same shape, so the choice is
yours to make.

| Flag | Effect |
|---|---|
| `--remove-undeclared-links` | Unlink the weave-root symlinks `rwv doctor` reported at undeclared names |

**It unlinks; it does not delete.** The file each link pointed at is untouched,
and `rwv doctor` printed the target, so a link removed by mistake is one
`ln -s` away. Nothing else at the weave root is reachable: a real file is never
touched, nor is a symlink pointing anywhere other than this project's copy of
that same path.

Names belonging to a *disabled* integration are not included here — those have
their own finding and plain `rwv materialize` removes what rwv authored.

## Invocation

```
rwv materialize [--regenerate] [--remove-undeclared-links]
```

No arguments.

Run `rwv materialize --help` for the full clap surface.

## Output

Install hook output goes to stderr. On success there is no confirmation
message.

## Exit codes

- `0` — hooks ran successfully.
- `3` — the rest is done, and a file or rwv's part of one stays as it is, a file,
  folder or link of yours stands in a link's place, or an integration's tool was
  not run over a lock file that can't be kept; the output names each, with what
  settles it.
- `1` — no project is presented by this checkout, the workspace could not be resolved, the manifest failed to parse, or an
  integration hook returned an error.

## Examples

Refresh a workweave's ecosystem state after syncing source in:

```
rwv sync ../other-weave
rwv materialize
```

Select a project fast, materialize later:

```
rwv activate web-app --no-materialize
rwv materialize
```

## Common errors

- *`op-in-progress`* — an operation is recorded in this workspace or leases
  it. See `rwv explain op-in-progress` for what unblocks it.
- *nothing is materialized at `<path>`: no project is active here* — a primary
  weave with no `.rwv-active`. There is no project to materialize until one is
  selected; run `rwv activate <name>`.
- *managed file missing … run `rwv doctor --fix` to regenerate* — the project's
  ecosystem config was never authored (or was deleted). `materialize` never
  authors; `rwv doctor --fix` does.
- *`<integration>`: its tool was not run, for `<file>` was changed, and there is
  no repository to keep that in* — make the project a git repository, or move the
  file away.
- *`rival-integrations-enabled`* — `rwv.toml` enables two rival integrations,
  so nothing was changed. `rwv integration swap <from> <to>` keeps
  one of them, or `rwv integration set-enabled <name> false` turns one off.
- *`[integrations.<name>]` block(s) yielded no settings* — a malformed
  integration setting; nothing was changed. Write each key the refusal lists
  with `rwv integration set <name> <key> <value>`, or remove it with `rwv
  integration set <name> <key> --unset`, then rerun.
- *integration activate-hook error* — an install command returned non-zero. Fix
  the underlying ecosystem problem and rerun.
- *`<name>` is a weave-root link into project `<p>` at a name `<p>` no longer
  declares* — not an error, a standing `rwv doctor` finding. Re-run this verb
  with `--remove-undeclared-links` to unlink exactly the links it named.
