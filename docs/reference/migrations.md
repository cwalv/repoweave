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

`rwv doctor --migrate` migrates what rwv 0.25.0 and later wrote. State only an older release wrote is refused as `unmigrated` `below-floor`, naming the release to migrate it with: rwv 0.27.2 carries every arm the floor has passed. Where an operation of this release stands in the workspace whose project file holds it, no earlier release runs there: the refusal names the edit that release's migration makes, to make by hand, then the line marking the file resolved and the operation's own `--continue`.


## Arms

Arms run in the order given here, each only once every arm it waits on has no site
left anywhere in the weave. All but the first two wait on
[`op-record-schema`](#op-record-schema).

### `marker-name`

**Written by** rwv 0.17.0 to 0.25.0. **Waits on** nothing.

**State.** A `.rwv-workweave` marker written as JSON with `primary`, `project` and `parent` and no `name`.

**Why it changed.** The marker carries the workweave's own name, so a lost index is rebuilt whole wherever the directory is. A release that wrote no name kept it only in the project's workweave index.

**What `--migrate` does.** Writes the whole current marker. The name is the one the project's index records for that directory, read at the old path while the file there stands, else at the path this release keeps the index. A marker neither records a name for is not migrated: `rwv doctor --migrate` lists it as withheld, with the `rwv workweave create <name> --project <project> --dir <dir>` line, run in the parent the marker records, that names the workweave and keeps what it holds, and fails until that has run; `rwv doctor` reports it as an unreadable marker.

**Refused by** every verb that resolves the workweave root, `rwv doctor` included.

### `index-path`

**Written by** rwv 0.13.0 to 0.25.0. **Waits on** `marker-name`.

**State.** A project's workweave index at `projects/<project>/.rwv-workweave-index`, inside the project checkout.

**Why it changed.** A workweave index is kept with the project clone, in the directory its worktrees share, so every workweave reaches it from its own checkout and `git clean` in the primary's checkout cannot reach it.

**What `--migrate` does.** Writes the index into the clone's shared directory, listing each workweave a checkout of the clone sits in with the parent its marker records, and taking the old file's `container` as the basedir. Then removes the old file. An index already there is kept. It waits for `marker-name`, which reads the names the old file records.

**Refused by** every verb that reads the workweave index.

### `op-record-schema`

**Written by** rwv 0.6.0 to 0.28.4. **Waits on** `marker-name`, `index-path`.

**State.** A `.rwv-op` operation record, or an `.rwv-op-lease`, that an earlier release wrote: a record with no schema or in schema 8, 9, 10 or 11, a lease with no schema or in schema 1.

**Why it changed.** An operation record is read only by the release that wrote its schema: this release can neither resume an earlier one nor roll it back, so what it holds is released by discarding it.

**What `--migrate` does.** Says that the release that wrote the record can still end the operation whole, with `--continue` or `rwv abort`. Prints the line that discards the record, `rwv -C <workspace> abort --discard-unreadable-record`, for where that release cannot be had, and runs nothing: the discard moves nothing back, so it is the operator's to choose. An operation that holds several workspaces is named once, where its record is, and the one line releases them all. While one stands in any workspace of the weave, or a record or lease nobody can read, nothing below is migrated anywhere, so that the release that wrote it can still end it.

**Refused by** every verb that finds the workspace held by the operation, and `rwv abort`.

### `member-keys`

**Written by** rwv 0.17.0 to 0.25.0. **Waits on** `op-record-schema`.

**State.** A member entry of `rwv.toml` that names `version` where `branch` is now expected, or `submodules` where `recurse-submodules` is.

**Why it changed.** The keys were renamed so each says what it holds: the branch a member tracks, and whether its submodules are recursed into.

**What `--migrate` does.** Renames the keys in place, keeping the file's comments and key order: `version` becomes `branch`, `submodules = "skip"` becomes `recurse-submodules = false`, and `submodules = "local"`, which is what an absent `recurse-submodules` means, is dropped. It writes the working file and the project's HEAD commit of it, and commits only that, in one commit: any other edit to `rwv.toml`, and any edit to another file, stays uncommitted where it was. It withholds the commit while a rebase, merge or cherry-pick is in progress in the project repo. A value of `submodules` other than `"local"` or `"skip"`, or an entry that names both a key and its replacement, is not guessed at: the line names it and leaves the file. Every commit that still names the keys is read through the same rename, never rewritten.

**Refused by** every verb that reads the project's `rwv.toml`.

### `discard-unrecognized`

**Written by** rwv 0.27.1 to 0.27.1. **Waits on** `op-record-schema`.

**State.** A `discard-unrecognized` key in the `[workweave]` table of `rwv.toml`, and any `ignore-if-unknown` entry that names it.

**Why it changed.** Removing what nothing declares disposable at a workweave's root is asked for on each run, with `--discard-unrecognized` on `rwv workweave delete`, so no setting holds it.

**What `--migrate` does.** Removes the key and the `ignore-if-unknown` entries that name it, in the working file and in HEAD's, committing only that, together with what `member-keys` rewrites in the same file.

**Refused by** every verb that reads the project's `rwv.toml`.

### `gita-integration`

**Written by** rwv 0.1.0 to 0.28.4. **Waits on** `op-record-schema`.

**State.** A table `[integrations.gita]` in `rwv.toml`, on or off, for an integration rwv no longer has.

**Why it changed.** `rwv each` runs a command in every repo and `rwv status` shows where each stands. gita keeps its own list of repos, which `gita add` writes.

**What `--migrate` does.** Removes the table, in the working file and in HEAD's, committing only that, together with what `member-keys` rewrites in the same file. Then removes the weave-root links `gita/repos.csv` and `gita/groups.csv`, and the project's `gita/repos.csv` where git does not track it and it lists the members as rwv would. `gita/groups.csv` stays and is the project's own.

**Refused by** every verb that reads the project's `rwv.toml`.

### `lock-driver`

**Written by** rwv 0.13.0 to 0.28.2. **Waits on** `op-record-schema`.

**State.** `.gitattributes` assigns `rwv.lock` `merge=rwv-ours`, or the clone's config defines `merge.rwv-ours` for it, or defines `merge.rwv-lock.driver` as another command than this release's.

**Why it changed.** The `rwv-ours` driver kept one side of every lock merge, so the lock lost the other side's pins. The `rwv-lock` driver merges pins three-way, and a command for it that is `rwv lock --merge-driver` alone leaves one side in `rwv.lock`, unmarked, where git finds no `rwv` to run.

**What `--migrate` does.** Replaces the lock's line in HEAD's `.gitattributes` with `rwv.lock merge=rwv-lock`, last in the file, committing only that, and in the working file with its other edits in place; installs the `rwv-lock` definition in the clone's config, then unsets the superseded keys. A missing line or definition is not this state: `rwv doctor --fix` sets it up. It withholds the commit while a rebase, merge or cherry-pick is in progress in the project repo.

**Refused by** every verb that writes the project repo or its lock.

### `starting-state-refs`

**Written by** rwv 0.5.0 to 0.25.0. **Waits on** `op-record-schema`.

**State.** A starting-state ref in rwv's `pre-abort` namespace, or one in its `pre-op` namespace with nothing below the operation's key, in a project's store or a member's.

**Why it changed.** A starting state is filed one ref per thing it saved, under its operation's key, so it can be listed and put back; the refs an earlier release filed hold one commit each and no more.

**What `--migrate` does.** Keeps each commit no branch reaches as a restore point, reusing the one that already holds it, then drops the ref. Nothing is lost: `rwv restore-point list` names what was kept.

**Refused by** no verb; `rwv doctor` reports it.

### `branch-records`

**Written by** rwv 0.9.0 to 0.25.0. **Waits on** `op-record-schema`.

**State.** A branch that a workspace of the weave stands on, and that holds no record of how it lands: the branch each project's primary checkout stands on, or the branch of a workweave its project's index records.

**Why it changed.** A weave branch's record says whether it is declared, tracked by `rwv.toml`, or a feature, and the branch it lands into; the verbs that pin, align or land read it.

**What `--migrate` does.** Writes the record: the primary's branch `declared`, and each workweave's branch a feature onto the branch its recorded parent workspace stands on, as `rwv workweave create` records a new seat. It writes only where the branch holds no record, so it never replaces one, and records nothing for a branch no workspace stands on.

**Refused by** every verb that reads the record of the branch it stands on.

### `digests-format`

**Written by** rwv 0.14.0 to 0.28.4. **Waits on** `member-keys`, `discard-unrecognized`, `gita-integration`.

**State.** A project's `.rwv-owned-digests`, in a workspace's project directory, that records which generated files rwv accepted and not what rwv last wrote: it has no `last-wrote` field.

**Why it changed.** A file, or rwv's part of one, that is as rwv last wrote it may be written again without a question, and one that is not may hold an edit of yours. The record tells the two apart.

**What `--migrate` does.** Adds `last-wrote`, in every workspace for every project, and asks nothing. rwv's part of a file, a generated file and a `[workweave]` copy count as rwv's where they are as committed, as rwv would write them now, or as the file they were copied from; an uncommitted pin where it is the commit the member stands on. A generated file of an enabled integration, or rwv's part of a file, that is none of these is kept as a restore point first. Everything else is taken for yours and left as it is. One list names what was kept and what was taken for yours: before rwv writes there, it asks or keeps a restore point. Every digest recorded before is kept. It activates nothing and installs no hooks. A project with no record gets one where something of rwv's stands uncommitted in it. Where rwv can't tell the files of a checkout apart, its record begins anew with the digests recorded before, and the line says so. rwv 0.28.4 doesn't read this record, so every checkout gets it or, where an `rwv.toml` doesn't read, none does; then the `.rwv-op-lease` that keeps 0.28.4 out is laid at the root of each workspace.

**Refused by** every verb that writes, in a workspace where a project has such a record; what ends a stopped operation, `rwv doctor` and the `--dry-run` of `rwv push` run.

### `history-unset`

**Written by** rwv 0.17.0 to 0.26.1. **Waits on** `member-keys`, `discard-unrecognized`, `gita-integration`, `lock-driver`, `digests-format`, `branch-records`.

**State.** A branch that other branches land into, checked out in a workspace whose `rwv.toml` gives no top-level `history`.

**Why it changed.** `history` says how a landing composes work onto its target, `linear`, `merge` or `ff-only`; a weave that gave none is asked, because the choice changes the target's history and is never defaulted.

**What `--migrate` does.** Prints the line that sets it, `rwv -C <workspace> branch set-history --project <project> <linear|merge|ff-only>`, once every other arm has migrated what that verb reads, and runs nothing.

**Refused by** `rwv sync` and `rwv land` onto the target.


## Retired names

Every name an earlier release wrote in a namespace rwv owns is kept here, so that a
name which a newer release might also write is never taken for one, and so that state
older than the floor is refused with the release that migrates it.

| Subject | Name | Written by | Route |
|---|---|---|---|
| a table of `rwv.toml` | `lock` | 0.17.0–0.23.0 | rwv 0.27.2: `rwv -C <checkout> doctor --fix` |
| a field of `rwv.lock` | `workweave` | 0.1.0–0.16.0 | none: it reads as damage |
| the `version` of an `rwv.lock` entry | `a tag or branch name` | 0.1.0–0.23.0 | rwv 0.27.2: `rwv -C <checkout> lock --commit --project <project>` |
| a workweave branch shaped | `<project>--<name>/<segment>` | 0.1.0–0.15.0 | rwv 0.25.0: `rwv doctor --fix --all` |

