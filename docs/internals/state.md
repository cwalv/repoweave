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
| `.rwv-op-held` | each other workspace an operation mutates | one operation | the lease; `rwv abort` removes it, and `rwv doctor --fix` removes a dead one |
| `.rwv-op-lease` | the primary root and each workweave root | the workspace | nothing: published whole. The next verb that writes lays a missing one |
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
its SHA-256 (`Content::Digest` in `src/plan.rs`), for an ended entry may be kept in a
store. Its new text lies in the folder aside alone. Where somebody cleaned that away
after a kill, the run goes back or leaves the file, and an undo can't bring back what
such a file said before.

A file that git has in a checkout neither before nor after, and that a restore or a way
back writes over, stands in the entry by the id of its text, which the entry doesn't
hold: the restore point made of it does. The commit of a restore point isn't held
either, but for one that is a branch's tip (`RestorePointMark::is_of_a_tip`). Once a
restore point is dropped, git lets what it held go, and an undo that needs it refuses.

Of an address the open entry has all, in a file that its owner alone may read, and the
kept one has `***` for a password or token (`src/address.rs`). An undo then leaves the
setting to whoever set it, and refuses until its address is the old one again but for
that. A setting that is a secret by what it is, `credential.*` or `*.extraHeader`, no
plan takes.

`.rwv-<entry>/` beside a file a run changes or a clone or folder it takes away
(`src/writer/aside.rs`) is its folder aside: `new/` holds what is to stand
there, `old/` what stood, `going/` what is being deleted. `<entry>` is an entry's name, thirteen digits or more,
a hyphen and eight hex digits, which no other name of rwv's has. A run makes it
before it takes any claim, holds `rwv-writing` in it, and removes it before its
entry. The next run that writes in the same folder sweeps one whose maker is
dead and that no entry names, as long as `old/` is empty. Two weaves may keep their
workweaves in one folder, so outside its own root a weave does so only where the
folder's `.gitignore` names that root, which it does from the first moment on. A kill
just before that leaves an empty folder, which the run's own note has the next
command remove; without one it stays. What lies in `old/`
without an entry is somebody's: it is named and never removed. A clone, a checkout, or
a folder or file at a root (`Is` in `src/plan/clones.rs`) that is taken away lies in
`old/` too, in a folder that is made once the entry stands. Once its store or the entry's
file says that the run has gone through, and nothing that counts in it has changed
since it was planned, it's moved on to `going/`, whole, and deleted there. What lies in
`going/` is rwv's to delete whenever it's found, with an entry or without, and nobody
looks at it again. One that somebody worked in stays in `old/` and is named, and so
does one whose end neither could note.

A checkout whose folder somebody removed by hand leaves a record in its store. That is
taken away by itself (`src/plan/records.rs`), also with an operation of git's stopped in
it or with the stores of its submodules. Before the entry stands, one commit is made that
leads to all that nothing else leads to, but for what is in those stores, and the entry
says what restore point it's to be. Once the entry has ended and the record is still as
it was planned, the restore point is made and the record is moved to `going/` in
`.rwv-<entry>/` in its store, whole, and deleted there. One that changed or was locked in
between stays, is named, and gets no restore point. An undo doesn't bring a record back.

A root that goes (`src/plan/roots.rs`) is no change of its own. What the run takes
away in it lies in a folder aside beside the root, as deep in `old/` as it lay in the
root. Once all of that is deleted, the folders it lay in go one by one, up to the root,
each only while it's empty. A root with something in it stays and is named.

A file that only rwv writes (`OwnFile` in
`src/state_file.rs`) is replaced by one move over it, so it never goes for a
moment; any other changes by two moves, and between them its name is empty.

What in a clone or a checkout counts as worked in is every file by its place, length
and time, and what the index lists (`AllInIt` in `src/vcs/clone_at.rs`). An object in a
store, loose or in a pack, counts by its name alone: git gives one that's there a new time
whenever it's to write the same again, as rwv's own look at a clone of jj's has it do. Three
things don't count: when the index was written, for whoever asks git how the files stand has
it written anew; `FETCH_HEAD`, for a fetch in the background writes it; and what git
ignores under a name that an enabled integration declares as its tool's output, but
for a repository in it. Of a folder at a root either everything in it counts or only
the repositories in it (`HeldBy` in `src/vcs/clone_at.rs`), as its verb says. A
repository in any of them that is none of its own is looked at whole, and told by
itself, so that one that changed is named. Once all lies aside, a link in it that is
written relative, as git writes that of a submodule, is followed from where it stood. A
git that has a lock there is waited for up to a second.

A run that makes a checkout, puts or moves a clone, or makes a root that isn't there
yet, says so before its first folder aside: `<id>.lays`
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

A run has ended once a store keeps its entry, on or back. One whose plan changes
nothing in a store, such as a run that writes links and generated files alone, is kept
in none, so a project in no repository needs none for it. Nor is one that names, to keep
it, the store of a clone that the plan itself puts, as for the first repository of a
weave: every store it changes has to come with the plan then. In both the entry's own
file says that the run has ended, before anything that lies aside goes, and then it's
removed. Whoever finds it after a kill in between removes it and touches nothing it
wrote. A plan that changes nothing and only has tools run writes no entry at all
(`Plan::writes_no_entry`), and after a kill nobody names a tool that didn't run.

A `<id>.ended` in that folder is an entry that a person ended with everything
where it stood and whose text no store could keep: its store is gone, it changed
nothing in one, or not even its head could be read. No release reads it or takes it for open, since an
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

Branches at remotes go side by side, as many at once as the command has the writer
send (`Writer::sends_at_once`, one without a word). One store's go one after the
other, and one that depends on what a remote has (`Ground::Has`) waits for what is
sent there before it. The thread that runs the writer alone writes the entry, as
each ends. So after a kill with several on their way the entry names these, whose
pushes may go on without rwv, those that had not begun, and none that had ended
well. A send names the checkout git runs in, for a `pre-push` hook of the person's
looks at the files there; it's sent from none that is another store's.

Which hooks are owed follows from what the plan makes and from what the planner
says git would do for a branch to move so (`By` in `src/plan/afterwards.rs`). A
checkout that goes to another branch, and a submodule that comes along with its
member, need no such word. Nor does a clone that is put in its place: none ran where
it was brought, so its `post-checkout` is owed there as `git clone` runs it, and none
where it has no commit. For a merge or a rebase the run has git's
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

An entry that stands is carried on where it can be, and else taken back. One whose plan
says so (`Draft::goes_back_where_cut_short` in `src/plan.rs`), or that a person stopped,
is only ever taken back (`called_off`), and stays open where it can't be: carrying on a
delete would lose what its person stopped it for. Of a retiring landing the one who
takes it back records the retire as stopped (`mark_retire_stopped` in
`src/op_state.rs`), so `rwv land --continue` and `rwv abort` go on from there.

Where a run changes only a part of a file (a value in a store's `config`, a line
in its `info/exclude`, a region of rwv's in a file a person edits), the folder
aside also has `was/`, with the text the new one was made from. Where a person
saved another text while theirs was in `old/`, that one stays there and is
named. A checkout's new index is made in `was/` too, and comes to `new/` once it's
whole.

A store's `config` and a checkout's `index` change as git changes them, under
`config.lock` and `index.lock` and by one move over them
(`src/writer/gits_file.rs`). Such a lock says "rwv", the entry and the process,
so one that a killed run left is told from git's. The end of the entry removes
it, and till then git writes nothing in that file. Where the run died before its
entry stood, the next run that claims the store removes it.

## What a power cut can take

The writer (`src/writer.rs`) never waits for the disk, as git by default waits for
none of its loose objects, its index and its refs. Its promise is about a kill:
wherever that comes, the next command brings all of a run to one side, by what stands
there. The order it writes in is for that alone: a text is whole before it has its
name, a copy of what stood is made before anything moves over it, and the entry stands
before anything it tells of changes.

A power cut can also take what was written shortly before it, in any order. After one
in or right after a command a weave can be half changed with no entry that says so, an
entry can be there that can't be read, or a file just written can stand there empty.
What was committed is as safe as git makes it, and comes back from git. A person's own
uncommitted lines in a file that rwv had just written, `rwv.toml` above all, don't:
that is the only thing really lost. A person who has git wait, by `core.fsync`, has it
do so for rwv too: no such setting is changed.

What would keep everybody out for good is put right all the same. An empty HEAD at a
place an entry moves is taken for not written yet, and what stood is put back before
any git runs there (`src/writer/emptied.rs`). Two other things would shut a store to rwv
until a person deletes them: an empty ref of rwv's own that holds what entries need,
which is set from its log or else begun anew, and that is said, and the record of a
new checkout where neither its `gitdir` nor its `HEAD` says anything, which the next
command that writes removes (`src/writer/lays.rs`). A claim without a text is
nobody's, which counts where a filesystem has no locks and a claim is judged by what it
says.

A lock on an index that rwv had laid may have lost what says that it's rwv's. It looks
like git's own then, so it stays, as one that git leaves does. The next command that
needs it stops and names the file, which can be removed once no git runs there.

## Refs

Every ref rwv writes is below `refs/rwv/` and in a namespace of `RwvRef`
(`src/git/rwv_ref.rs`), which names it, its owner and how long it lives.
`rwv doctor` reports a ref below `refs/rwv/` in no namespace as
`unrecognized-starting-state-ref`. rwv sends none of them to a remote, where the paths
on this disk that an entry has would go along; `git push --mirror` by hand does. Plain `rwv doctor --fix` leaves it;
`--drop-unrecognized-refs` keeps what it points at as a backup where no branch
reaches it, then removes it.

| Namespace | Owner | Lifetime | What it holds |
|---|---|---|---|
| `refs/rwv/pre-op/<key>/…` | `src/git.rs` | one operation | savepoints: the checkout (`checkout/<branch>` or `detached`) and each moved branch (`ref/<branch>`) at the start of an operation; `<key>` is the op id, with `-target` or `-in-place` for another workspace's. Abort consumes them; `rwv doctor --fix` drops or converts an orphaned one |
| `refs/rwv/backup/<branch>/<id>` | `src/git/backup.rs` | until dropped | backups, marked `rebased` or `superseded` by the id's prefix; abort's slots `<branch>/aborted` and `<branch>/aborted-working-copy` by the whole id, overwritten by the next abort. `rwv restore-point list`, `drop` and `prune` are the only readers and writers of the ones an operator sees; a `superseded` one is the old tip of a remote-tracking branch a fetch found rewritten, and the unpushed-commit counts read it as published |
| `refs/rwv/records/<op>/<n>` | `src/git/bring.rs` | one operation | the outcome of step `n` of operation `<op>`, written by the backend inside the step's bracket: a commit whose tree holds it and whose parent keeps the commit it names reachable. The operation's verb reads and releases it |
| `refs/rwv/entries/log` | `src/git/ref_writes.rs` | as long as its log | what the last entry of `src/writer.rs` in this store needs to be finished or taken back: a commit whose parents are the commits it moved refs from and to, here or afterwards at a remote, and whose message is the entry once it has ended, on or back, but for the digests of the files it found and laid in a checkout: those serve whoever clears what lies aside, and only the entry's own file has them. Those before it are held by the ref's log alone, and go when git lets that expire |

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
