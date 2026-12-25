# Every piece of state rwv keeps

> **Implementation, not interface.** Nothing in this document is a stable
> surface: the structures described here may change without notice, and
> operating on them directly — with shell tools, file edits, or git commands
> against rwv-managed state — is not supported. Operations on or between
> workweaves go through rwv verbs. If you need an operation no verb provides,
> that is a UX gap: file it rather than working around it at the file level.

One list of what rwv leaves on disk and in the VCS's own structures, who writes
each piece, how long it lives, and what a killed process leaves behind. Field
schemas are in [op-state](./op-state.md); the claims and the temp sweep are in
[concurrency](./concurrency.md).

Scope words: *workspace* is a weave root or a workweave root; *project* is
`projects/<p>/`; *store* is the git directory a clone's worktrees share;
*private dir* is the git directory of one checkout (`.git/worktrees/<n>/` in a
workweave).

## Files that are a state record

Each is a variant of `StateFile` (`src/state_file.rs`) and is written through
`StatePath`, which publishes durably (`src/durable_file.rs`).

| File | Where | Lifetime | A kill leaves |
|---|---|---|---|
| `.rwv-active` | primary weave root | the workspace | nothing: published whole |
| `.rwv-workweave` | each workweave root | the workweave | nothing; restored from the index when missing or disagreeing |
| `rwv-workweave-index` | store of the project clone | the project clone | nothing: published whole under its claim |
| `rwv-one-run-takes` | store of the project clone | while a branch holds a take of another for one run: what it took in of it (`rwv sync --target`) or landed into it (`rwv land --target`). Written by that run, stamped by the other branch's landing, added to by each run that replays what the branch landed, let go by the holding branch's next plain sync once spent, or by the run `--taken-own` or `--taken-landed` states it to, but for what is stated own, kept until the target holds it; `rwv abort` puts back what the op record holds of it | nothing: published whole under its claim |
| `rwv-workspace-state` | private dir of the project checkout | the workspace | nothing; a file a newer rwv wrote refuses every reader as `newer-workspace-state`, and an unreadable one reads as absent and is rewritten by the next `update` or `switch` |
| `rwv.lock` | project, tracked | history | nothing |
| `.rwv-owned-digests` | project, machine-local | the workspace | nothing: published whole under its claim |
| `.rwv-op` | the workspace that owns an operation | one operation | the record, by design; `rwv abort` or `--continue` ends it |
| `.rwv-op-lease` | each other workspace an operation mutates | one operation | the lease; `rwv abort` removes it, and `rwv doctor --fix` removes a dead one |
| `.rwv-landing.lock` | `rwv-landings/<digest>/` in the store of the project clone | one operation (a landing carries it) | the claim; the next landing takes over a dead one |
| `.rwv-fetch.lock`, `rwv-workweave-index.lock`, `rwv-one-run-takes.lock`, `.rwv-owned-digests.lock` | store, store, store, project | one critical section | a file whose holder died, which the next claimant takes over |
| `<name>.tmp.<pid>.<key>.<n>` | beside each file above | one write | a temp, swept by the next publish of its name |

`rwv-landings/` is removed with its last claim. A short claim is a lock on its
file (`src/liveness.rs`); where the filesystem has no advisory locks it is the
file's existence, and a holder on another host is cleared by
`rwv doctor --fix --release-unreachable-claims <path>`.

`.rwv-op.running`, beside `.rwv-op`, is no `StateFile`: the process that runs
the operation, a `--continue` included, holds a lock on it
(`Running::hold_beside`, `src/liveness.rs`) from before it writes the record
until it removes the record, which removes this file first. `rwv abort` and
`--continue` refuse while it is held. A kill leaves the file with nobody holding
its lock, which reads as ended; where the filesystem has no advisory locks, the
pid and host it names stand in.

## The operation log

Written by `src/oplog/` below `.rwv/log/` of the primary, for a verb that
writes on the jj engine. They are not `StateFile`s: `Log` is their only writer.

| File | Lifetime | A kill leaves |
|---|---|---|
| `<entry>.json` | 30 days, and as long as it is open | the entry, open: each change was published in it before it was made. `--continue` goes on in it and `rwv abort` takes it back; where no operation is recorded, the next verb that writes ends it if all its changes were made and takes them back if not |
| `<entry>.json.running` | one run of the verb | the file, with nobody holding its lock, which is how the next verb knows the run is over |

When it begins, an entry says of each repo the branch it is on, its tip, and each
remote's copy of a branch that stands elsewhere than the branch (`Seen`). From the
last an undo tells what a landing made from what it took in from upstream.

A verb that changes the weave and is not undone leaves an entry that has ended as
it is written, with no change in it and `Ends::NotUndone` saying why. Dispatch
names those verbs (`not_undone_because` in `src/cli/dispatch.rs`), and the entry
is written before the first change that would have been recorded, or at
`undo::changes_something` for a verb that makes none of those. `rwv abort` removes
it with the operation it is of.

`VERSION` (`src/oplog/entry.rs`) goes up where something an entry says comes to
mean something else, or a struct in it gets another field. A new kind of `Change`
or `Ends` does not raise it: a release that does not know the kind reads the head
of the entry and no more, so it counts as unreadable, by name.

A change is recorded at one of three places: the start of a store's write
(`src/jj/pending.rs`), the publish of a file an undo puts back (`StatePath`, and
`Manifest::edit_file` for `rwv.toml`), and the making or removal of a checkout. A write refused before
it began is not recorded. One put back in the same run is followed by its
reverse. One a kill cut short is put back or finished by the store's next open,
and the next verb that writes adds the reverse of what was put back.

`rwv undo` writes its entry the other way round (`src/jj/undo.rs`): it judges
every repo and file, makes the commits it needs, and publishes the entry with
all its changes in it before it makes the first. So a kill leaves an entry that
says what is still to do, and the next verb that writes makes the rest of it or,
where something stands in the way, takes back what was made.

## Refs

Every ref rwv writes is below `refs/rwv/` and in a namespace of `RwvRef`
(`src/git/rwv_ref.rs`), which names it, its owner and how long it lives.
`rwv doctor` reports a ref below `refs/rwv/` in no namespace as
`unrecognized-starting-state-ref`. Plain `rwv doctor --fix` leaves it;
`--drop-unrecognized-refs` keeps what it points at as a backup where no branch
reaches it, then removes it.

| Namespace | Owner | Lifetime | What it holds |
|---|---|---|---|
| `refs/rwv/pre-op/<key>/…` | `src/git.rs` | one operation | savepoints: the checkout (`checkout/<branch>` or `detached`) and each moved branch (`ref/<branch>`) at the start of an operation; `<key>` is the op id, with `-target` or `-in-place` for another workspace's. Abort consumes them; `rwv doctor --fix` drops or converts an orphaned one |
| `refs/rwv/backup/<branch>/<id>` | `src/git/backup.rs` | until dropped | backups, marked `rebased` or `superseded` by the id's prefix; abort's slots `<branch>/aborted` and `<branch>/aborted-working-copy` by the whole id, overwritten by the next abort. `rwv restore-point list`, `drop` and `prune` are the only readers and writers of the ones an operator sees; a `superseded` one is the old tip of a remote-tracking branch a fetch found rewritten, and the unpushed-commit counts read it as published |
| `refs/rwv/records/<op>/<n>` | `src/git/bring.rs` | one operation | the outcome of step `n` of operation `<op>`, written by the backend inside the step's bracket: a commit whose tree holds it and whose parent keeps the commit it names reachable. The operation's verb reads and releases it |
| `refs/rwv/log/<entry>` | `src/jj/log_ref.rs` | until its entry expires, or `rwv leave` | one commit per operation-log entry: the commits its changes go from and to as its parents, with the commit that keeps each checkout it removes or takes back at a stop; and in its message the repo's part of the entry. Expiry of the entry drops the ref |
| `refs/rwv/waits/<checkout>` | `src/jj/present/waits.rs` | while it waits | the last of the copies a checkout waits with on a conflict, which reaches the others: git's gc would otherwise take them. It names nothing: a removal of the store counts the copies as commits no ref holds |

A branch `rwv-records` (local and remote-tracking), one TOML per branch, holds
the branch records (`src/records.rs`, `src/git/records.rs`); it is advanced by
compare-and-swap and published like any branch.

## Commit trailers

| Trailer | Written by | Read by |
|---|---|---|
| `Rwv-Writer:` on records commits | `src/records.rs` | `writer_of`, the release that last wrote a branch's entry |
| `Rwv-Repin:` on project commits | `src/repin.rs` | the unmerged-commit listing, log, cherry-pick |
| `Rwv-Picked-From:` on a cherry-picked project commit | `src/cherry_pick.rs` | `cherry-pick --continue` |

## Files in a private dir or store

| Name | Written by | Lifetime | A kill leaves |
|---|---|---|---|
| `rwv-replayed-<old>-<onto>`, with `.todo` and `.rewritten` | `src/git/replay.rs`, from the rebase's own `exec` | one operation | the files; abort and cleanup remove every `rwv-replayed-*` |
| `rwv-hold` | `src/git/bracket.rs` | the checkout | the empty file; it is never removed. A writer holds it exclusive for one call, a reader shared for an instant, and the kernel lets go when the holder dies |
| `rwv-marker` | `src/git/bracket.rs` | one call | the marker: the operation, its key, where it started, its intent, how far it got and the VCS process it runs. With no live holder and no running process it reads as interrupted, and only `recover` removes it |
| `rwv-record` | `src/git/checkout_record.rs` | the checkout | the checkout's own record of a keyless write: a stop that waits, or an outcome not yet printed |
| `rwv-settled` | `src/settle.rs` | the checkout | the commit and role (`read-only` or `writable`) the checkout's files were last settled for. A settle after an operation that wrote nothing in the member skips it while the record names the member's role and commit; a missing, stale or unreadable record is a settle, so a kill between the permission changes and the record, or a hand edit of the record, costs one more settle. A hand change to a file's permission bits leaves the record matching, so only an operation that may have written in the member settles it again (`rwv doctor` reports it as `member-permissions`, and `--fix` settles it) |
| `rwv-scratch-<pid>` and `rwv-scratch-<pid>-<name>` | `Scratch`, `src/git/scratch.rs`: the drift refresh's two indexes, the commit, records, backup and replay indexes, the merge checkout | one call | the files; the next call to start sweeps what no live process holds |
| `rwv-store.lock`, in the store | `src/jj/hold.rs` | the store, until `rwv leave` | the file; `rwv leave` alone removes it, while it holds it. A writer of the store holds it exclusive, and the kernel lets go when the holder dies. It lists each lock file the holder made (`index.lock`, `HEAD.lock`, a ref's), with that file's identity; the next holder removes those still standing and no other |
| `rwv-store-writing`, in the store | `src/jj/pending.rs` | one write | the note of the write under way: each ref, checkout and record with where it was and goes, and whether all but refs, HEAD and jj's operation is written, the restore point a carry or a set-aside keeps edits in, by its name and commit, and the log entry it is part of. The next open to write makes that restore point's ref again where it is gone, puts the write back, or finishes one so marked, and says which. Where it can do neither, the note stays and every open to write refuses, until `--abandon-interrupted` gives the write up |
| `rwv-store-old/`, in each checkout the write moves | `src/jj/pending.rs` | one write | what the write replaces: a second name of each file and of the index, and copies of HEAD and the stop files. All of it is there before the note is. The open that settles the note removes it |
| `rwv-store-given-up/<n>/`, in the store | `src/jj/pending.rs` | the operator's to delete | a write given up: its note, moved in last, and each checkout's `rwv-store-old`, by the name of its git directory. File `f<n>` there is the note's `n`th |
| `rwv-jj-integration` | `src/jj/integrate.rs` | a stopped merge, rebase or copy the jj engine made | the integration's own record of what it was asked for and has made so far. An unreadable one refuses, naming the file, while the stop stands |
| `rwv-waits` | `src/jj/waiting.rs` | while a conflict waits there | what the checkout goes on from: its branch and where that stands, the commits copied with the copy of each, what the copies stand on, and the copy in conflict its files show. An unreadable one refuses, naming the file |
| `rwv-jj-making` | `src/jj/pending.rs` | one call | the empty file: the checkout's `.jj` is half made, and the next open removes both |

## What rwv keeps in the VCS's own structures

| Where | What | Written by |
|---|---|---|
| the HEAD reflog | a drift refresh's set-back marker (subject `rwv: set back to the tip its files hold, from <branch>`), read back to find the tip a checkout was set back from | `src/git/carry_edits.rs` |
| the stash | edits set aside by `--set-aside-edited-drift` (subject `rwv: edits set aside from <branch>`), read back to restore them | `src/git/carry_edits.rs` |
| the HEAD reflog | the drift baseline: the entry a refresh compares the checkout against; a checkout with no entry refuses | `src/git.rs` |
| git config `rwv.url-remote` (`--local`, project repo) | which remote the project's URL names | `src/git.rs` |
| git config `merge.rwv-lock.*`, `merge.rwv-ours.*`, and a committed `.gitattributes` line for `rwv.lock` | the merge drivers git runs when merging `rwv.lock` | `src/git.rs`, `rwv setup` |
| `.git/info/exclude` (`.gitignore` when the directory is no repo root) | lines that exclude machine-local state files, appended and never removed | `ensure_ignored_in_dir`, `src/workweave_index.rs` |
| `.git/worktrees/<n>/` | a workweave's checkout registration | the VCS, through `rwv workweave create` |
| `rebase-merge/`, `MERGE_HEAD`, `CHERRY_PICK_HEAD`, unmerged index entries | operations in progress, left as the VCS leaves them; abort cancels only those the op record names | the VCS |
