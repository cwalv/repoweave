# Releases across machines

A project is shared through its repositories. Every machine that clones it reads the same committed `rwv.toml` and `rwv.lock`, and the branch records it publishes, and the machines upgrade `rwv` at different times. So two directions matter:

- **A newer rwv reading what an older one wrote.** repoweave is alpha: a release may change a format in a clean break, and the next verb refuses until the change is migrated. `rwv doctor --migrate` migrates it, and [Upgrade rwv](../../how-to/upgrade-rwv.md) gives the steps; [Migrations](../../reference/migrations.md) lists each migration, the releases that wrote the state it reads, and the oldest release it reads.
- **An older rwv reading what a newer one wrote.** This is what a team on mixed releases meets the day one machine upgrades and pushes. This page states what rwv promises then.

## The promise

An rwv never reads a shared file as if it said less than it does. A key, field or value it does not know makes it refuse, naming its own version and the upgrade, unless the file itself declares that key safe to ignore. In that case rwv reads the key as absent, says so, and keeps it.

rwv keeps this promise from 0.27.2. An earlier release reads a key it does not know in `[workweave]`, and a field of a member's `rwv.lock` entry it does not read, as absent; 0.27.0 and 0.27.1 also have `rwv doctor --fix` remove an unknown `rwv.toml` key. A machine on such a release reads a project a newer one wrote as saying less.

Each release keeps the promise only for what it can recognize. A release reads the [`ignore-if-unknown`](../../reference/formats.md#ignore-if-unknown) list only if it is the first release with the list or a later one. To an earlier release the list is itself an unknown key, refused like any other, so the first project that lists a key is a one-time break for every machine still on such a release. [Upgrade rwv](../../how-to/upgrade-rwv.md#a-project-a-newer-rwv-wrote) says what to do about it.

## `rwv.toml`

[Formats](../../reference/formats.md) has the full rules: [Unknown keys](../../reference/formats.md#unknown-keys) and [`ignore-if-unknown`](../../reference/formats.md#ignore-if-unknown). Read across releases, they come to this:

| `rwv.toml` holds | An rwv that does not know it |
|---|---|
| A key that `ignore-if-unknown` does not list | Refuses to load the project: the key is a typo, or a newer rwv wrote it and the remedy is to upgrade. Plain `rwv doctor --fix` leaves it; only `--drop-unknown-keys` removes it. |
| A key that `ignore-if-unknown` lists | Reads it as absent. `rwv status` prints a line for it and `rwv doctor` reports [`ignored-manifest-key`](../../reference/doctor-findings.md#ignored-manifest-key). Every verb that writes the file keeps the key and its entry, and a merge carries both. |
| A value it has no spelling for, under a key it knows | Refuses to load the project, saying the value is a typo or a newer rwv's and naming the upgrade. In an integration's settings it is reported by `rwv doctor` as [`malformed-settings`](../../reference/doctor-findings.md#malformed-settings) instead, and the integration does not run. A list entry cannot make a value ignorable. |
| A key an earlier release read and this one retired | Refuses, listed or not, naming `rwv doctor --fix`, which removes it and its entry. |

A list entry naming a key an rwv *does* know changes nothing for that rwv: it reads the key as ever. It reports the entry as [`listed-known-key`](../../reference/doctor-findings.md#listed-known-key), since a release that reads the list but not the key would ignore it, and the next verb that writes `rwv.toml` removes the entry.

Three rules keep this sound over time:

- **A key's meaning is frozen.** A release that wants a key to mean something new adds a new key. It never gives an existing key, or a value of one, a new meaning, because an older rwv would read the new meaning as the old one.
- **A key goes on the list only when ignoring it is safe.** A release lists a key it adds only when an older rwv that ignores it still does what the operator meant. A key whose absence would loosen what rwv guards is never listed, so an older rwv refuses it instead of acting without it.
- **Retired names are never reused.** An rwv that still reads a retired name would read it with its old meaning.

## `rwv.lock`

Both levels of the lock are strict: the top level and each member's entry. The lock has no list of keys that are safe to ignore. Its fields are derived from the members, so an rwv that does not know a field cannot keep it current, and dropping the field loses it. A reader that meets a field it does not know refuses the lock as a newer rwv's, naming the upgrade.

A release adds a new lock field only while `rwv.toml` holds a key older releases refuse. So any project an older rwv can load has a lock that rwv can read.

### The verbs that rewrite the lock

Every verb that writes the lock refuses a lock holding a field or value it does not know, naming the upgrade, whether it reads that lock from the working tree, from HEAD, or from another commit it merges or replays: the lock, the project's HEAD and its working tree stay as they were. [Formats](../../reference/formats.md#the-verbs-that-write-the-lock) lists the verbs. A lock that does not parse for any other reason is refused too, by every verb that writes from it; only `rwv lock` and `rwv lock --commit`, which compute every pin from the checkouts, write it afresh, pinning nothing until each member is pinned again.

## Branch records

The records branch is published with the project and read by every machine (see [Records and modes](./branch-records.md)). An rwv reads an entry it cannot parse, one a newer rwv wrote with a key or mode it does not know or one that is damaged, as [`target/unreadable`](../../reference/refusals.md#targetunreadable), for that branch only; the other branches read as usual. A merge or publish keeps the entry's bytes as they were. A verb that aligns the workspace to that branch while it is checked out refuses, naming the release that wrote the entry and `rwv branch set-mode`, and `rwv status` reports the alignment as unread. No verb rewrites the entry except `rwv branch set-mode`, run on purpose: upgrading reads it instead.

## Machine-local state

Each workspace also keeps files and refs that are not shared between machines: `.rwv-active`, the `.rwv-workweave` marker, the workweave index, the workspace's alignment state, `.rwv-owned-digests`, `.rwv-op`, its lease `.rwv-op-held`, the `.rwv-op-lease` that keeps rwv 0.28.4 and earlier out, and the `.rwv-op.running` beside it, `rwv-one-run-takes`, claims, and the refs under `refs/rwv/`. [Formats](../../reference/formats.md) describes the files among them. They belong to the release that runs in that workspace.

**Downgrading is not supported.** Once a newer rwv has run in a weave, an older one there meets state it may not read. Where a file holds only fields or values the older rwv does not know, it refuses, naming the field and the upgrade, and writes nothing; where a file is damaged some other way, it keeps the repair that file has always had. Per file:

| State | What an older rwv does with a newer release's |
|---|---|
| `.rwv-op`, its lease | `.rwv-op`: every verb that reads it refuses as [`unreadable-op-record`](../../reference/doctor-findings.md#unreadable-op-record). The lease: one written in another schema, or with a key this release does not know, refuses as [`unreadable-op-lease`](../../reference/refusals.md#unreadable-op-lease), naming the release that wrote it. Either way the refusal prints `rwv -C <workspace> abort --discard-unreadable-record`, which removes the record or lease, the leases it holds on other workspaces and its landing claims, and moves nothing back. A workspace gone for good is released by `rwv doctor --fix --forget-gone-workspace <dir>`. |
| `.rwv-op.running`, `rwv-one-run-takes` | A release before them does not know them and ignores them, without a word: a plain `rwv sync` there replays what a branch took in for one run as it did before, and `rwv abort` there does not wait for a running verb. |
| Landing claims | A landing into that target refuses as [`claim-unreadable`](../../reference/doctor-findings.md#claim-unreadable). `rwv doctor --fix --release-unreadable-claims-on <target>` releases the target's, `--release-unreadable-claims <path>` the claim or takeover guard file it names, one per value as the finding prints it, and `rwv abort --discard-unreadable-record` the claims of the operation it ends. |
| A checkout's own records | A verb that would write the checkout refuses. |
| `.rwv-owned-digests` | Every verb that decides from it refuses as [`unreadable-owned-state`](../../reference/doctor-findings.md#unreadable-owned-state), naming the upgrade; `rwv materialize` and `rwv activate`, which rebuild a damaged one, refuse to rebuild it. |
| The workweave index | Verbs refuse as [`unreadable-workweave-index`](../../reference/doctor-findings.md#unreadable-workweave-index) `newer`, naming the upgrade, and `rwv doctor --fix` does not rebuild it. A damaged index is `rebuildable`, and `rwv doctor --fix` rebuilds it from the markers on disk, except while a workweave's marker is a newer rwv's. |
| `.rwv-workweave` | Refused as [`unreadable-marker`](../../reference/doctor-findings.md#unreadable-marker), naming the upgrade. Nothing rewrites it: not `rwv doctor --fix`, and not the restore from the index that verbs run in a workweave. |
| The workspace's alignment state | Every verb that reads it refuses as [`newer-workspace-state`](../../reference/refusals.md#newer-workspace-state), naming the upgrade; `rwv status` reports the alignment as unread. A damaged one reads as absent, and the next `rwv update` writes it afresh. |
| `refs/rwv/*` | A ref whose name the older rwv does not recognize is reported as [`unrecognized-starting-state-ref`](../../reference/doctor-findings.md#unrecognized-starting-state-ref) and left; only `rwv doctor --fix --drop-unrecognized-refs` removes it, keeping its commit as a restore point first. |
| `.rwv-active` | [`unreadable-active-project`](../../reference/doctor-findings.md#unreadable-active-project); `rwv doctor --fix` removes it and `rwv activate` replaces it. |

rwv 0.28.4 and earlier write nothing in a workspace where this release has written: [`.rwv-op-lease`](../../reference/formats.md#rwv-op-lease--what-keeps-rwv-0284-and-earlier-out) makes each of their commands that writes refuse. Their `rwv doctor --fix` still runs. To go back to one of them in the same weave, end every operation and every stopped command with this release first, then delete that file and `.rwv-owned-digests` in the primary and in each workweave. At the primary's root, with every folder that holds workweaves named: `../.workweaves`, and each workweave made elsewhere with `--dir`:

```bash
find . ../.workweaves -maxdepth 6 \( -name .rwv-op-lease -o -name .rwv-owned-digests \) -delete
```

Leave `../.workweaves` out where there is none: `find` ends with 1 over a folder that is missing, though it deletes the rest. Don't use this release there afterwards: its next command that writes lays the file again, and the older one is shut out once more. Where the older one has written a generated file meanwhile, that command refuses instead and names `rwv doctor --migrate`, which shuts it out. The older `rwv doctor` reports `refs/rwv/entries/log`, this release's log, as [`unrecognized-starting-state-ref`](../../reference/doctor-findings.md#unrecognized-starting-state-ref) in each project; that is harmless. What is lost is rwv's own record of what it last wrote: this release then takes every uncommitted generated file and pin for yours.

The refusal of the older release prints a line with `abort --discard-unreadable-record`. It takes the file away in that workspace alone, and the older `rwv` writes there beside this one. Don't type it.

These refusals bind only releases that make them; a release before them may rebuild or rewrite such state instead. Going back is safest in a weave the newer one has not run in: clone the project afresh with the older `rwv`. The one supported step to an older release is to the bridge a below-floor refusal of `rwv doctor --migrate` names, before the newer release has written to the weave: [Upgrade rwv](../../how-to/upgrade-rwv.md#4-below-the-floor) says how.
