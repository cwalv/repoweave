# Migrations

`rwv doctor --migrate` migrates state an earlier release wrote. It runs from the
primary weave or from inside any workweave, whatever shape that workweave's marker
or its project's index is in, and it is always weave-wide: every project, every
workweave. It takes no other flag. `rwv doctor --fix` never runs it, and any other
verb that meets such state refuses, naming it.

```bash
rwv doctor --migrate
```

It prints one `[migrated] <arm>: <place>: <what it wrote>` line per site, a
`[withheld] <arm>: <place>: <why>` line, followed by the line that clears it, for a
site it left, and exits 0 only when nothing remains. A weave holding nothing from
an earlier release prints that and exits 0, and a second run does nothing. A kill
anywhere in it is finished by running it again.

Plain `rwv doctor` reports each place as one finding, [`unmigrated`](./doctor-findings.md#unmigrated),
whose sub-kind is the arm's token below.

## The floor

`rwv doctor --migrate` migrates what rwv 0.25.0 and later wrote. State only an older release wrote is refused as `unmigrated` `below-floor`, naming the release to migrate it with: rwv 0.27.2 carries every arm the floor has passed.


## Arms

Arms run in the order given here, each only once every arm it waits on has no site
left anywhere in the weave.

### `marker-name`

**Written by** rwv 0.17.0 to 0.25.0. **Waits on** nothing.

**State.** A `.rwv-workweave` marker written as JSON with `primary`, `project` and `parent` and no `name`.

**Why it changed.** The marker carries the workweave's own name, so a lost index is rebuilt whole wherever the directory is. A release that wrote no name kept it only in the project's workweave index.

**What `--migrate` does.** Writes the whole current marker. The name is the one the project's index records for that directory, read at the old path while the file there stands, else at the path this release keeps the index. A marker neither records a name for is not migrated: `rwv doctor` reports it as an unreadable marker, with the `rwv workweave create <name> --project <project> --dir <dir>` line that names the workweave and keeps what it holds.

**Refused by** every verb that resolves the workweave root, `rwv doctor` included.

### `index-path`

**Written by** rwv 0.13.0 to 0.25.0. **Waits on** `marker-name`.

**State.** A project's workweave index at `projects/<project>/.rwv-workweave-index`, inside the project checkout.

**Why it changed.** A workweave index is kept with the project clone, in the directory its worktrees share, so every workweave reaches it from its own checkout and `git clean` in the primary's checkout cannot reach it.

**What `--migrate` does.** Writes the index into the clone's shared directory, listing each workweave a checkout of the clone sits in with the parent its marker records, and taking the old file's `container` as the basedir. Then removes the old file. An index already there is kept. It waits for `marker-name`, which reads the names the old file records.

**Refused by** every verb that reads the workweave index.


## Retired names

Every name an earlier release wrote in a namespace rwv owns is kept here, so that a
name which a newer release might also write is never taken for one, and so that state
older than the floor is refused with the release that migrates it.

| Subject | Name | Written by | Route |
|---|---|---|---|
| a table of `rwv.toml` | `lock` | 0.17.0–0.23.0 | rwv 0.27.2: `rwv -C <checkout> doctor --fix` |
| a field of `rwv.lock` | `workweave` | 0.1.0–0.16.0 | none: it reads as damage |
| a workweave branch shaped | `<project>--<name>/<segment>` | 0.1.0–0.15.0 | rwv 0.25.0: `rwv doctor --fix --all` |

