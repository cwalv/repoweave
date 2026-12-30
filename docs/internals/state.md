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

`.rwv-entries/` at the primary's root is no `StateFile` either: a folder with
one file for each run of the writer (`src/writer.rs`) that hasn't ended, and
nothing once all have. The next command that looks at anything a run has to
write in ends it first. Every command meets the open entries before it reads the
weave (`meet` in `src/open_entries.rs`). One that writes ends those that write in
a store its workspace has a checkout of, and, from whichever workspace of the weave
it runs, those that write a link at a weave root, a file only rwv writes, or a file
of a checkout without a commit; it names the others and leaves them. Where the workspace's own manifests don't read,
its stores can't be told, and every entry counts as in its way. One that only
reads ends none and names them. An entry spells the paths below the root from there, so
it goes along when the weave is moved. While it writes, a run holds `rwv-writing`
in that folder and in every store it looked at.

Of a file outside commits an entry has both texts only where git has the path, in the
index or in the commit the checkout is on, or where only rwv writes the file. Any
other, one that git ignores or doesn't know or at the weave's root, stands in it by
its SHA-256 (`Content::Digest` in `src/plan.rs`), for an ended entry is kept in a
store. Its new text lies in the folder aside alone. Where somebody cleaned that away
after a kill, the run goes back or leaves the file, and an undo can't bring back what
such a file said before.

`.rwv-<entry>/` beside a file a run changes or a clone it takes away
(`src/writer/aside.rs`) is its folder aside: `new/` holds what is to stand
there, `old/` what stood. `<entry>` is an entry's name, thirteen digits or more,
a hyphen and eight hex digits, which no other name of rwv's has. A run makes it
before it takes any claim, holds `rwv-writing` in it, and removes it before its
entry. The next run that writes in the same folder sweeps one whose maker is
dead and that no entry names, as long as `old/` is empty. Two weaves may keep their
workweaves in one folder, so outside its own root a weave does so only where the
folder's `.gitignore` names that root, which it does from the first moment on. A kill
just before that leaves an empty folder, which the run's own note has the next
command remove; without one it stays. What lies in `old/`
without an entry is somebody's: it is named and never removed. A clone that is
taken away lies in `old/` too, in a folder that is made once the entry stands.
Once its store or the entry's file says that the run has gone through, and
nothing in the clone has changed since it was planned, its store is given another
name (`.rwv-was-a-store`), by which nothing opens it as a clone, and it's
deleted. A folder with that in it is rwv's to delete whenever it's found, with
an entry or without. A clone that somebody worked in stays and is named, and so
does one whose end neither could note. A file that only rwv writes (`OwnFile` in
`src/state_file.rs`) is replaced by one move over it, so it never goes for a
moment; any other changes by two moves, and between them its name is empty.

A run that makes a checkout, or a root that isn't there yet, says so before its first
folder aside: `<id>.lays`
among the entries names the weave's root, the folders its folders aside lie in and
the stores that get a record of what is laid there, and the run holds a lock on
`<id>.rwv-writing` beside it for as long as it lives (`src/writer/lays.rs`). A
workweave stands beside its primary, so after a kill no command would come upon
either by itself. Every command that writes looks for such notes before it plans.
Where that lock is free and no entry `<id>` stands, it deletes each
checkout that lies in a folder aside of that run which nobody has claimed, with the
store's record of it, then the folders, and the note last. While an entry `<id>`
stands, that alone says what becomes of it all. A note that can't be read is named
and left, and one of another root, as a copy of a weave has it, is removed and
nothing with it.

A `<id>.ended` in that folder is an entry that a person ended with everything
where it stood and whose text no store could keep: its store is gone, or not
even its head could be read. No release reads it or takes it for open, since an
open entry is a `.json`. rwv never removes one; the person may, once nothing in
it is wanted any more.

An entry whose plan has something to do afterwards, a hook of the person's that git
would run once it's done, a tool to run or a branch to move at a remote, stays in that folder once it has ended, says so, and lists what
isn't done yet. It keeps nobody from writing. The run holds none of its claims by
then, but a lock on `<id>.json.running` beside it (`Running::hold_beside`), for
as long as it works, and a command that meets the entry meanwhile passes it by.
Where that lock is free, the command names what the entry lists with what a
person types to have it done, and does none of it. `Writer::told` removes the
entry once the person has been told. Where nobody can tell whether the run still
works, because the filesystem has no advisory locks and the process the file
names isn't known to be gone, every command names the list with that, and
nothing removes the entry.

Which hooks are owed follows from what the plan makes and from what the planner
says git would do for a branch to move so (`By` in `src/plan/afterwards.rs`). A
checkout that goes to another branch, and a submodule that comes along with its
member, need no such word. For a merge or a rebase the run has git's
`ORIG_HEAD` name the old tip before anything moves, and nothing puts that back.
Whether the person has set one is asked once all is written, for a commit may
bring the folder of hooks along, and an entry that has ended lists none that
isn't set.

A command whose tools make what belongs into its commit is two runs. The first
lists the command's own next step last (`Does::GoesOn` in
`src/plan/afterwards.rs`), which the writer never takes: it hands the lock back
as a `GoesOn`, and the first counts as at work until the command lets go of
that or dies. What the first took away is deleted before that, and where the deleting
stops at something, the first's entry stays for it alone once the command is
through. The entry of the second names the first and needs all that one
does, and while it stands it stands for the first: a command that only reads
says nothing of the first, and one that writes ends the second before it. Once
the second has gone on, whoever ends it removes the first's entry and then its
own. Where it goes back, or the command ends without it, the first is named like
any other. A command that finds nothing more to write says so itself
(`Writer::through`).

Where a run changes only a part of a file (a value in a store's `config`, a line
in its `info/exclude`, a region of rwv's in a file a person edits), the folder
aside also has `was/`, with the text the new one was made from. Where a person
saved another text while theirs was in `old/`, that one stays there and is
named.

A store's `config` and a checkout's `index` change as git changes them, under
`config.lock` and `index.lock` and by one move over them
(`src/writer/gits_file.rs`). Such a lock says "rwv", the entry and the process,
so one that a killed run left is told from git's. The end of the entry removes
it, and till then git writes nothing in that file. Where the run died before its
entry stood, the next run that claims the store removes it.

## What is on the disk, and when

A power cut is a kill that can also take what was written and not flushed, in any
order. The writer (`src/writer.rs`) flushes for its entry and for nothing else.
Each flush, with its reason:

| When | What | Without it |
|---|---|---|
| with the entry's own text, before that has its name (`Run::needed`, `src/writer/flushes.rs`) | the folders aside with all in them, the files and indexes that are to go, git's lock files, which have the new value of each ref since *prepare*, the locks on indexes, the records of checkouts that were made, what holds the commits, and the objects of those that this run made, but on Linux | the entry can go neither on nor back |
| the name of the entry | its folder | nothing tells of what follows |
| before the entry ends (`Run::moved`) | every place it names, whichever run moved it, the folders of those, and what is to hold the ended entry | an entry that is gone, and a change it counted that is gone too |
| before a new index or a git config comes to its place | that text, the copy of what stood, and the lock's text | an empty file under a name git reads; for an index what was staged goes with it |
| before a checkout's or a clone's link, or the lock on a record, has its name | its text | git finds no repository there, or takes the lock for a person's |
| before a text the entry has is laid anew has its name | its text | an empty file that is neither from nor to |
| before an entry is written again | its text. Where it names the locks of a git that runs, those and its name too | an entry nobody can read; locks nobody knows for ours |
| when an entry that can't be read is ended by a person's word | what holds its text, with its name | the only copy |

Between these nothing is flushed: the name of a thing that moved may be lost, and the
thing is then where it was. Claims, the names of git's locks and what is deleted once
an entry has ended are never flushed. A cut in that deleting can leave a part of a
clone, which is then named.

Many files are flushed at once (`flush_all`, `src/durable_file.rs`), by the cheapest
call that promises it: on Linux `syncfs` once for a file system, on macOS `fsync` for
each and `F_FULLFSYNC` once for the drive, on Windows `NtFlushBuffersFileEx` for each
and `FlushFileBuffers` once, where folders can't be flushed. No setting of git's is
read or changed.

`syncfs` writes out everything that waits on that file system, not only what the run
wrote. Where others have left much to write there, the run waits for that too, which can
take seconds. It's worth it: the other way is a flush for each file.

HEAD is the one file that git writes unflushed under its own name. An empty one at a
place the entry moves is taken for not written yet: the writer puts back what stood
before any git runs there. An empty index there has the text of its copy put back, and
is changed anew. An empty ref of rwv's own that holds what entries need is set
from its log, or begun anew.
A claim without a text is nobody's, which counts where a filesystem has no locks and a
claim is judged by what it says.

A power cut before an entry stands can leave two things without their text. The record
that git made for a new checkout may have lost its texts: the next command that writes
takes it away with the rest of what the note tells of, where neither its `gitdir` nor its
`HEAD` says anything. And a lock on an index that rwv had laid may have lost what says that it's
rwv's. It looks like git's own then, so it stays, as one that git leaves does. The next
command that needs it stops and names the file, which can be removed once no git runs
there.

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
| `refs/rwv/entries/log` | `src/git/ref_writes.rs` | as long as its log | what the last entry of `src/writer.rs` in this store needs to be finished or taken back: a commit whose parents are the commits it moved refs from and to, here or afterwards at a remote, and whose message is the entry once it has ended, on or back. Those before it are held by the ref's log alone, and go when git lets that expire |

A branch `rwv-records` (local and remote-tracking), one TOML per branch, holds
the branch records (`src/records.rs`, `src/git/records.rs`); it is advanced by
compare-and-swap and published like any branch.

## Commit trailers

| Trailer | Written by | Read by |
|---|---|---|
| `Rwv-Writer:` on records commits | `src/records.rs` | `writer_of`, the release that last wrote a branch's entry |
| `Rwv-Repin:` on project commits | `src/repin.rs` | whose a pin is, the unmerged-commit listing, log, cherry-pick |
| `Rwv-Picked-From:` on a cherry-picked project commit | `src/cherry_pick.rs` | `cherry-pick --continue` |

## Files in a private dir or store

| Name | Written by | Lifetime | A kill leaves |
|---|---|---|---|
| `rwv-replayed-<old>-<onto>`, with `.todo` and `.rewritten` | `src/git/replay.rs`, from the rebase's own `exec` | one operation | the files; abort and cleanup remove every `rwv-replayed-*` |
| `rwv-hold` | `src/git/bracket.rs` | the checkout | the empty file; it is never removed. A writer holds it exclusive for one call, a reader shared for an instant, and the kernel lets go when the holder dies |
| `rwv-marker` | `src/git/bracket.rs` | one call | the marker: the operation, its key, where it started, its intent, how far it got and the VCS process it runs. With no live holder and no running process it reads as interrupted, and only `recover` removes it |
| `rwv-record` | `src/git/checkout_record.rs` | the checkout | the checkout's own record of a keyless write: a stop that waits, or an outcome not yet printed |
| `rwv-settled` | `src/settle.rs` | the checkout | the commit and role (`read-only` or `writable`) the checkout's files were last settled for. A settle after an operation that wrote nothing in the member skips it while the record names the member's role and commit; a missing, stale or unreadable record is a settle, so a kill between the permission changes and the record, or a hand edit of the record, costs one more settle. A hand change to a file's permission bits leaves the record matching, so only an operation that may have written in the member settles it again (`rwv doctor` reports it as `member-permissions`, and `--fix` settles it) |
| `rwv-rewritten-<entry>` | `src/writer/afterwards.rs` | from right before the entry says it has ended until its `post-rewrite` hook has run | the commits a rebase wrote anew, for the hook to read. Where the hook failed or was cut off, the file stays for the line that runs it again, until the next rebase in that checkout sweeps what no entry names any more |
| `rwv-scratch-<pid>` and `rwv-scratch-<pid>-<name>` | `Scratch`, `src/git/scratch.rs`: the drift refresh's two indexes, the commit, records, backup and replay indexes, the merge checkout, the git directories that hooks are shown, whose folders link into the store's | one call | the files; the next call to start sweeps what no live process holds |

## What rwv keeps in the VCS's own structures

| Where | What | Written by |
|---|---|---|
| the HEAD reflog | a drift refresh's set-back marker (subject `rwv: set back to the tip its files hold, from <branch>`), read back to find the tip a checkout was set back from | `src/git/carry_edits.rs` |
| the stash | edits set aside by `--set-aside-edited-drift` (subject `rwv: edits set aside from <branch>`), read back to restore them | `src/git/carry_edits.rs` |
| the HEAD reflog | the drift baseline: the entry a refresh compares the checkout against; a checkout with no entry refuses | `src/git.rs` |
| git config `rwv.url-remote` (`--local`, project repo) | which remote the project's URL names | `src/git.rs` |
| git config `rwv.remote-branches-of` (`--local`, a submodule's repository in a workweave) | one value for each remote rwv gave it, `<name> <url>`: the branches under that remote's name were written as the canonical clone's copy of the submodule had last fetched them. A removal then takes them for the remote's, as in a clone whose log names a server, and not for commits of the submodule's own. It says nothing of a remote that has another url since, or that is a directory of this machine | `src/git.rs` |
| git config `merge.rwv-lock.*`, `merge.rwv-ours.*`, and a committed `.gitattributes` line for `rwv.lock` | the merge drivers git runs when merging `rwv.lock` | `src/git.rs`, `rwv setup` |
| `.git/info/exclude` (`.gitignore` when the directory is no repo root) | lines that exclude machine-local state files, appended and never removed | `ensure_ignored_in_dir`, `src/workweave_index.rs` |
| `.git/worktrees/<n>/` | a workweave's checkout registration | the VCS, through `rwv workweave create` |
| `rebase-merge/`, `MERGE_HEAD`, `CHERRY_PICK_HEAD`, unmerged index entries | operations in progress, left as the VCS leaves them; abort cancels only those the op record names | the VCS |
