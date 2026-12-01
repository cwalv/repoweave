# Releases across machines

A project is shared through its repositories. Every machine that clones it reads the same committed `rwv.toml` and `rwv.lock`, and the branch records it publishes, and the machines upgrade `rwv` at different times. So two directions matter:

- **A newer rwv reading what an older one wrote.** repoweave is alpha: a release may change a format in a clean break, and the next verb refuses until the change is migrated. [Upgrade rwv](../../how-to/upgrade-rwv.md) lists each migration and the repair that makes it.
- **An older rwv reading what a newer one wrote.** This is what a team on mixed releases meets the day one machine upgrades and pushes. This page states what rwv promises then.

## The promise

An rwv never reads a shared file as if it said less than it does. A key, field or value it does not know makes it refuse, naming its own version and the upgrade, unless the file itself declares that key safe to ignore. In that case rwv reads the key as absent, says so, and keeps it.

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

The verbs that write the lock (`rwv lock`, `rwv lock --commit`, and `rwv member pin`, `set-branch`, `add`, `remove` and `move`) refuse a lock holding a field or value they do not know, as every reader does, naming the upgrade: the lock, the project's HEAD and its working tree stay as they were. Only a lock that does not parse for any other reason is written afresh, pinning nothing until each member is pinned again.

## Branch records

The records branch is published with the project and read by every machine (see [Records and modes](./branch-records.md)). An rwv reads an entry it cannot parse as `unreadable`, for that branch only; the other branches read as usual. A merge or publish keeps the entry's bytes as they were. Only `rwv branch set-mode`, run on that branch, rewrites the entry. Until then the older rwv judges the branch as a declared branch.

## Machine-local state

Each workspace also keeps files and refs that are not shared between machines: `.rwv-active`, the `.rwv-workweave` marker, the workweave index, the workspace's alignment state, `.rwv-owned-digests`, `.rwv-op` and its lease, claims, and the refs under `refs/rwv/`. [Formats](../../reference/formats.md) describes each one. They belong to the release that runs in that workspace.

**Downgrading is not supported.** Once a newer rwv has run in a weave, running an older one there is outside the promise above. What the older one does with state the newer one wrote depends on the file:

| State | What an older rwv does with a newer release's |
|---|---|
| `.rwv-op`, `.rwv-op-lease` | Every verb refuses as [`unreadable-op-record`](../../reference/doctor-findings.md#unreadable-op-record). Only `rwv abort --discard-unreadable-record` removes them, and it moves nothing back. |
| Landing claims | A landing into that target refuses as [`claim-unreadable`](../../reference/doctor-findings.md#claim-unreadable). Only `--release-unreadable-claims` releases them. |
| A checkout's own records | A verb that would write the checkout refuses. |
| `.rwv-owned-digests` | Every verb that decides from it refuses as [`unreadable-owned-state`](../../reference/doctor-findings.md#unreadable-owned-state). `rwv materialize` or `rwv activate` empties it and records what is on disk as rwv's own. |
| The workweave index | Verbs refuse as [`unreadable-workweave-index`](../../reference/doctor-findings.md#unreadable-workweave-index). Plain `rwv doctor --fix` rebuilds it from the markers on disk, dropping the recorded basedir, anything the newer release recorded that the markers do not hold, and any workweave without a usable marker. |
| `.rwv-workweave` | A field the older rwv does not know is ignored, and dropped the next time anything rewrites the marker. A marker it cannot read but that names its primary and project is migrated as [`legacy-workweave-marker`](../../reference/doctor-findings.md#legacy-workweave-marker). Ordinary verbs run in the workweave also restore it from the index, keeping only its primary, project, parent and name. |
| The workspace's alignment state | Read as absent. `rwv update` and `rwv switch --detach` then write it afresh, losing a branch rename the newer release had begun. |
| `refs/rwv/*` | A ref whose name the older rwv does not recognize is reported as [`unrecognized-starting-state-ref`](../../reference/doctor-findings.md#unrecognized-starting-state-ref), and plain `rwv doctor --fix` deletes it. It first keeps the commit as a restore point, but only if no branch reaches it. |
| `.rwv-active` | [`unreadable-active-project`](../../reference/doctor-findings.md#unreadable-active-project); `rwv doctor --fix` removes it and `rwv activate` replaces it. |

To go back to an older release, use a weave the newer one has not run in: clone the project afresh with the older `rwv`. A newer rwv's shared files are then refused as described above, so that older rwv cannot act on them as if it understood them.
