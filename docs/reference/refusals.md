# Refusals

When `rwv` declines to act on purpose, the last lines it prints are route lines,
one per condition it refused on:

```
rwv explain <token>
```

A refusal comes in one of two shapes, and both end that way.

A refusal that judged repos prints one line for each repo and the axis it was
judged on, `rwv <verb>: <repo>: <kind> <state>`, with what the state lists
beneath it: files, paths, what a remote answered. Then `choices:` lists what
each state can run, the commands spelled out, and names the directory to run a
choice in where that is not the one the verb ran in. A printed `rwv` choice
leaves unfilled only a `<...>` placeholder for a value only you can choose, such
as a branch or workweave name, a target, a history or a revision; rwv never
guesses it. Then
one route line per distinct kind. The kinds are the first entries below; each lists its states and
every choice a state prints. Under `--json`, the verb's envelope carries the
same repos in its `refused` array, each with its `path`, `axis`, `state`,
`subject`, `listed`, `facts` and `choices`; a verb that refused before printing
anything prints `{"$schema": "<url>", "refused": [...]}` instead.

A refusal that names a condition prints `Error:` and its reason, then one route
line naming the condition's token: a kebab-case name for the *condition*, one
token per condition, renamed before 1.0 only with a CHANGELOG entry that says
so. It names neither the message, which may be reworded, nor the site,
which may move. Every such message is written to stand on its own: it names
what stopped and what unblocks. What an entry adds is the part a message cannot
carry — why the rule exists, which exit applies under which circumstances, and
where the rule sits in the machine.

This page has one entry per kind and per token, under that exact name, so a
refusal you met in the terminal can be looked up without translation. A kind or
token that `rwv doctor` also reports has its one entry on
[Doctor findings](./doctor-findings.md) instead.

## Reading an entry

Run the command the refusal printed:

```bash
rwv explain edits
```

`rwv explain` serves the entry below verbatim. A kind or token whose condition
`rwv doctor` also reports keeps its single entry on
[Doctor findings](./doctor-findings.md) — one condition has one entry
wherever that entry lives, and `rwv explain` finds it either way.

## What does and does not carry a token

A route line means **rwv could have acted and declined**: a precondition it will
not cross, or an input it will not accept. Absence is informative. A verb that
completes can print the same block for a state it reports and does not judge a
refusal: `rwv land` reports a branch it landed into as `push-branch` `ahead`,
`rwv fetch` and `rwv status` report `pin` states. There the exit status tells
the two apart: a refusal exits 1, a report on a completed verb exits 0. An error
with no route line is a passthrough (a VCS or filesystem failure), an internal
invariant, or an argument the parser rejected before any verb ran — those
print `error:` and exit 2, where a refusal exits 1.

## Kinds

A kind that `rwv doctor` also reports has its one entry, states and choices
included, on [Doctor findings](./doctor-findings.md):

- [`unparseable-project`](./doctor-findings.md#unparseable-project)
- [`pin`](./doctor-findings.md#pin)
- [`history-disagreement`](./doctor-findings.md#history-disagreement)
- [`alignment`](./doctor-findings.md#alignment)
- [`missing-lock-merge-driver`](./doctor-findings.md#missing-lock-merge-driver)
- [`interrupted-checkout-write`](./doctor-findings.md#interrupted-checkout-write)

The others follow.

### `edits`

**Condition.** A checkout the verb must move, rewrite, record or remove holds uncommitted changes, or is stopped in the middle of a VCS operation.

**Why.** Moving or removing a checkout over uncommitted changes would lose them or tangle them into a half-applied result, and recording its tip would describe something other than what is on disk. An operation in progress holds a partial result that only the tool which started it can finish. A project that shares a checkout with the project the weave root presents runs its install hooks against it on activation, and would build against edits made under the other project.

**States.** A verb that judges a repo in one of these prints `rwv <verb>: <repo>: edits <state>`, with what the state lists beneath it, and refuses unless its row below says it completes.

| State | Means | Refused by |
|---|---|---|
| `dirty` | the checkout has uncommitted changes, listed by file | `rwv sync` and `rwv land`, for a repo it would rebase or fast-forward (tracked changes only); `rwv cherry-pick`, for a repo the port moves; `rwv update --remote`, for a member it would move in its checkout; `rwv switch`, for a member it would move; `rwv lock`, for a member, without `--dirty` (tracked changes only); `rwv pull`, for project-repo files its fast-forward would overwrite; `rwv member set-role <repo> reference` and `rwv member remove --delete`; replay's prune of a dropped member; `rwv workweave delete` and `rwv land --retire`, for every checkout in the workweave; `rwv activate`, for a member the project shares with the project the weave root presents; `rwv update` and `rwv pull`, for such a member that is not aligned for a project the weave root does not present |
| `drift left in place` | the checkout's branch moved without its files, by a move made in another checkout or by a bare ref update in this one, and the refresh that brings it to its commit wrote none of these paths, listed, for the reason named: a path changed after it was read or something on disk was in the way, the branch moved again, the checkout holds unresolved conflicts, or the write failed. They still hold the old tip's content, so committing them would record the move's reverse. The checkout's other edits are judged once the drift is refreshed; a landing lists them beside it, with no choice of their own until then. Where its drift cannot be read at all (no record of where the checkout stood, its branch moved to a commit that does not contain where it stood, or part of the move taken in a way its history does not show), nothing it holds is judged an edit and the one choice sets aside every difference; where only the record is missing, recording the files as standing on the tip is the other, for a checkout where no difference is the move reversed. Setting every difference aside is the choice too for a checkout no manifest lists, which `rwv doctor --fix` does not refresh. Where the checkout is stopped in a merge or copy, nothing is refreshed, since concluding it would record the move's reverse, and the one choice abandons the operation | `rwv land`, for a checkout whose edits it judges, in either workspace; every verb that judges a checkout's edits |
| `moved and edited` | the checkout's branch moved without its files, by a move made in another checkout or by a bare ref update in this one, and each listed file was changed both by that move and by an uncommitted edit here, or stands where the move puts a file or directory of its own. Nothing in the checkout is refreshed or recorded while such a file stands, so the move's other files still hold the old tip's content and a commit there would record the move's reverse; the checkout's other edits get no choice of their own. The merge and the set-aside each hand the edits to the VCS against the tip the files hold, so what is merged or set aside is the edits alone | every verb that judges a checkout's edits; `rwv doctor` judges it with or without `--fix`, for a checkout in either workspace; conflicted files are judged `unresolved` first |
| `unresolved` | the checkout holds conflicted files, listed, with no operation in progress, as a merge of edits onto a moved tip leaves the files it could not resolve: each holds both versions between conflict markers, and no commit is possible until each is resolved and marked resolved | every verb that judges a checkout's edits; it is judged in place of `dirty` |
| `set back` | the merge or set-aside of edits onto a branch's moved tip pointed the checkout at the tip its files hold, named in the subject with the branch it left, and did not finish: the VCS refused the next step, its reason quoted, or the run was stopped. The checkout's commit names what the files hold, so the listed edits are the only difference from it and a commit or a set-aside made here records them and nothing of the move. Running the merge or the set-aside again carries them onto wherever the branch is then | every verb that judges a checkout's edits; `rwv doctor --fix` included |
| `carry interrupted` | a carry of the checkout's edits onto its branch's moved tip was cut short, by a kill or by a step that failed, its reason quoted; the restore point named in the subject holds the files and the next-commit versions as they stood before it. Finishing the carry writes only what still stands as the carry left it, and turns any path changed since into a conflict; walking away puts the checkout back as the restore point holds it | every verb that judges a checkout's edits; `rwv doctor --fix` included |
| `submodule behind` | each listed submodule's checkout stands at an earlier commit than the one its member records, by as many commits as listed, and holds no edits of its own: the member's history moved the submodule and its checkout was not moved with it, as for a member that does not recurse into its submodules. Committing it would record the commit the checkout stands at, undoing the move | every verb that judges a checkout's edits |
| `submodule at another commit` | a listed submodule's checkout has commits that the one its member records lacks, or has an operation in progress, and none is listed for edits of its own: a commit was made or checked out in it, or the member moved to another commit without it. Each is listed with how many commits it is beyond the recorded one and behind it, and whether no branch, tag or remote's copy holds the one it stands at. Moving such a submodule to the recorded commit would leave its commits without a name, so that is not offered for it. Where it was the member that moved, recording the commit the submodule stands at undoes that move. A rebase, merge, cherry-pick, revert or bisect in progress in a submodule is named, and nothing else is offered until it ends | every verb that judges a checkout's edits |
| `mid-operation` | a rebase, merge, cherry-pick, revert or bisect is in progress, named. It is the checkout's only line: where its commit stands and what it holds are the operation's until it ends | `rwv sync` and `rwv land`, for a repo it would rebase or fast-forward; `rwv cherry-pick`, for a repo the port moves; `rwv workweave delete` and `rwv land --retire`, for every checkout in the workweave, whatever its discard flags; `rwv switch`, `rwv member set-branch`, `rwv member pin`, `rwv lock` and `rwv push`, for a member not where it would put it or read it; `rwv update` reports it for a member it would move, and moves the others; `rwv activate`, `rwv update` and `rwv pull`, for a shared member as `dirty` is |
| `rwv.toml or rwv.lock uncommitted` | the project repo's only uncommitted changes are to `rwv.toml` or `rwv.lock`, or either is not yet tracked | `rwv push` and `rwv switch`; `rwv branch create`, for an `rwv.lock` where the branch starts at another commit than the checked-out one; `rwv cherry-pick`, for the project repo, before anything moves; in a detached project repo the choice is `rwv branch create`, which carries both files |
| `lock unresolved` | the project repo's `rwv.lock` is conflicted: a merge, rebase or copy the lock merge driver could not settle left it conflicted with both pins marked, or a driver that could not run left one side in the working file with the conflict recorded only by the VCS. Resolve it to the pins you mean and mark it resolved | every verb resolved for a project, until it is resolved, among them: `rwv sync` and `rwv status`; `rwv doctor` and `rwv abort` run |
| `commit mid-operation` | the project repo is in the middle of a merge, rebase, cherry-pick or revert, named, with each path still conflicted listed. A commit made there now would become that operation's commit, concluding it with only what the commit carries. The operation ends by its own continue, which commits what you marked resolved, or by its abort | every verb that commits the project repo: the `rwv member` and `rwv branch` setters; `rwv lock --commit` and `rwv doctor --fix`, as it commits the project repo; `rwv sync`, `rwv land`, `rwv pull`, `rwv cherry-pick` and `rwv update --remote`, as it starts; each operation's own `--continue` runs; `rwv abort` runs |
| `replay differs` | under linear history the replay finished and the replayed tip's `rwv.toml` parses, but differs from the merge of the values of the merge base, the commit replayed onto and the branch's tip before the replay, each entry that differs listed; an entry both sides changed differently keeps the tip's value. Nothing is committed until the file is settled | `rwv sync`, `rwv land` and `rwv pull --merge-upstream`, when it first reads what the replay produced; `rwv abort` runs |

**Choices.** Each state's choices print under `choices:` in this order, with a directory named where a choice does not run where the verb did. A state with no row here prints none.

| State | Choice | Spelled | Where | Keeps work because |
|---|---|---|---|---|
| `dirty` | C13: commit your edits, or set them aside | VCS action (git: `git -C <checkout> commit --all -m <message>`, `git -C <checkout> stash push`) | the checkout | both keep edits |
| `dirty`, for `rwv workweave delete` | C13: commit your edits, or set them aside | `rwv workweave delete <ww> --project <project> --discard-uncommitted` | the primary | both keep edits |
| `dirty`, for `rwv lock` | record the checkout's commit, leaving these uncommitted edits out of the lock | `rwv lock --dirty` | here | the edits stay in the checkout, uncommitted |
| `dirty`, for `rwv update --remote` | record the checkout's commit, leaving these uncommitted edits out of the lock | `rwv update --remote --dirty` | here | the edits stay in the checkout, uncommitted |
| `dirty`, for a removal of a clone that is the repo's only store | commit your edits: removing the clone removes anything set aside in it | VCS action (git: `git -C <checkout> commit --all -m <message>`) | the checkout | the commit keeps them; the removal refuses a commit no remote has |
| `dirty`, where it lists repositories put into the checkout | move each repository listed out of the checkout: a commit or a set-aside here holds none of its files | — | the checkout | it stands elsewhere, whole |
| `dirty`, where all it lists are repositories put into the checkout | let the repositories listed go with the checkout | `rwv workweave delete <ww> --project <project> --discard-uncommitted` | the primary | the delete still refuses over one that holds what no remote has |
| `dirty`, for a member whose role is `reference` | set your edits aside: a `reference` member holds no local changes | VCS action (git: `git -C <checkout> stash push`) | the checkout | the VCS keeps them, set aside |
| `dirty`, for a member whose role is `reference` | keep your edits: make the member `owned`, which holds local changes | `rwv member set-role <m> owned` | any workspace | keeps the edits; changes the member's role |
| `drift left in place` | land again once nothing else is changing the checkout: the landing reads it afresh and refreshes what still holds the old tip | `rwv land` | here | a refresh writes only paths that still hold the old tip's content |
| `drift left in place` | land again once nothing else is changing the checkout: the landing reads it afresh and refreshes what still holds the old tip | VCS action (git: `git -C <checkout> status`); `rwv land` | here | a refresh writes only paths that still hold the old tip's content |
| `drift left in place` | refresh again once nothing else is changing the checkout: doctor reads it afresh and refreshes what still holds the old tip | `rwv doctor --fix` | the checkout's workspace | a refresh writes only paths that still hold the old tip's content |
| `drift left in place` | set aside every difference from what the checkout stands on, the edits with the move's reverse, so its files match it; take back only your own files from what was set aside afterwards | VCS action (git: `git -C <checkout> stash push`) | the checkout | what is set aside keeps every difference, edits included |
| `drift left in place` | unmark the listed paths marked to be added with no content recorded, which leaves each an untracked file, then set aside every difference from what the checkout stands on, the edits with the move's reverse, so its files match it; take back only your own files from what was set aside afterwards | VCS action (git: `git -C <checkout> restore --staged -- <paths>`, `git -C <checkout> stash push`) | the checkout | unmarking leaves each file on disk; what is set aside keeps every other difference, edits included |
| `drift left in place` | record that the checkout's files stand on its branch's tip, so every difference reads as an edit, where none of them is the branch's move reversed | `rwv doctor --fix --take-files-as-edits <checkout>` | the checkout's workspace | nothing is written to the files; a difference that is the move reversed is then judged an edit like the rest |
| `drift left in place` | abandon the operation that stopped | `rwv abort`, against the stopped operation's workspace | here | `rwv abort` moves only what the operation moved, back to where it found it |
| `moved and edited` | merge each listed file's edit onto the moved tip, refreshing the move's other files | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | the working copy and the VCS's record of it are kept as a restore point before anything is written; the VCS merges the edits as it merges local changes on a checkout, leaving a file it does not resolve conflicted |
| `moved and edited` | set the listed files' edits aside with the VCS, each taking the moved tip's content, refreshing the move's other files | `rwv doctor --fix --set-aside-edited-drift <checkout>` | the checkout's workspace | the VCS keeps the edits, each version it records included, against the tip the files held; the report prints the command that merges them back onto the moved tip |
| `moved and edited` | move out of the way what stands where the moved tip puts each listed path: a link or file where its directory goes, a directory or an untracked file, ignored or not, where its file goes; then merge each edit onto the moved tip | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | the working copy and the VCS's record of it are kept as a restore point before the merge writes anything |
| `moved and edited` | clear the mark that tells the VCS to treat each file listed in the command as unchanged, so the VCS compares it and a restore point keeps it, then merge or set aside again; the mark stays cleared | VCS action (git: `git -C <checkout> update-index --no-assume-unchanged -- <assumed>`) | the checkout | nothing is written but the VCS's mark on each file |
| `moved and edited` | clear the mark that tells the VCS to treat each file listed in the command as outside the working copy, so the VCS compares it and a restore point keeps it, then merge or set aside again; the mark stays cleared | VCS action (git: `git -C <checkout> update-index --no-skip-worktree -- <skipped>`) | the checkout | nothing is written but the VCS's mark on each file |
| `moved and edited` | clear what the VCS says stopped it, quoted in the subject, then merge again | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | the working copy and the VCS's record of it are kept as a restore point before the merge writes anything |
| `unresolved` | resolve each conflicted file, then mark it resolved | VCS action (git: `git -C <checkout> add -- <paths>`) | the checkout | nothing is written but what you write |
| `set back` | merge each listed file's edit onto the moved tip, refreshing the move's other files | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | the working copy and the VCS's record of it are kept as a restore point before anything is written; the VCS merges the edits as it merges local changes on a checkout, leaving a file it does not resolve conflicted |
| `set back` | set the listed files' edits aside with the VCS, each taking the moved tip's content, refreshing the move's other files | `rwv doctor --fix --set-aside-edited-drift <checkout>` | the checkout's workspace | the VCS keeps the edits, each version it records included, against the tip the files held; the report prints the command that merges them back onto the moved tip |
| `set back` | drop what the VCS records for each listed path, each staying in the working copy, then merge again | VCS action (git: `git -C <checkout> restore --staged -- <paths>`); `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | the restore point taken before the merge holds each recorded version; dropping the record writes nothing to the working copy |
| `set back` | move out of the way what stands where the moved tip puts each listed path: a link or file where its directory goes, a directory or an untracked file, ignored or not, where its file goes; then merge each edit onto the moved tip | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | the working copy and the VCS's record of it are kept as a restore point before the merge writes anything |
| `set back` | once no VCS process is running in the checkout, remove the lock on the VCS's record of the checkout a killed one left, named in the subject, then merge again | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | the lock holds no work; the restore point taken before the merge holds every edit |
| `set back` | check the branch it left, named in the subject, out of the other checkout the subject names, then merge again | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | nothing here is written until the merge, which keeps a restore point first |
| `set back` | create the branch it left, named in the subject, again at the tip it should hold, then merge again | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | nothing here is written until the merge, which keeps a restore point first |
| `set back` | clear what the VCS says stopped it, quoted in the subject, then merge again | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | the working copy and the VCS's record of it are kept as a restore point before the merge writes anything |
| `set back` | clear the mark that tells the VCS to treat each file listed in the command as unchanged, so the VCS compares it and a restore point keeps it, then merge or set aside again; the mark stays cleared | VCS action (git: `git -C <checkout> update-index --no-assume-unchanged -- <assumed>`) | the checkout | nothing is written but the VCS's mark on each file |
| `set back` | clear the mark that tells the VCS to treat each file listed in the command as outside the working copy, so the VCS compares it and a restore point keeps it, then merge or set aside again; the mark stays cleared | VCS action (git: `git -C <checkout> update-index --no-skip-worktree -- <skipped>`) | the checkout | nothing is written but the VCS's mark on each file |
| `set back` | merge back the edits the newest set-aside kept, named last in the subject, once the checkout stands on its branch; any earlier one named there is taken back the same way, with its own id, once what the one taken back before it brought back is recorded | `rwv restore-point restore <m> <set-aside> --merge` | the checkout | the set-aside record stays until you drop it |
| `carry interrupted` | merge each listed file's edit onto the moved tip, refreshing the move's other files | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | the working copy and the VCS's record of it are kept as a restore point before anything is written; the VCS merges the edits as it merges local changes on a checkout, leaving a file it does not resolve conflicted |
| `carry interrupted` | put the checkout back as the carry's restore point, named in the subject, holds it: set back, off its branch, with the edits it held before the carry | `rwv restore-point restore <m> <restore-point> --whole` | the checkout's workspace | what stands is kept as a new restore point before anything is put back |
| `submodule behind` | move each submodule named to the commit its member records | VCS action (git: `git -C <checkout> submodule update --checkout -- <paths>`) | the checkout | the recorded commit, or a branch, a tag or a remote's copy in its store or the canonical clone's copy of it, holds the commit it stood at |
| `submodule behind`, for `rwv workweave delete` | C13: commit your edits, or set them aside | `rwv workweave delete <ww> --project <project> --discard-uncommitted` | the primary | both keep edits |
| `submodule at another commit` | finish or abandon the operation in progress in the submodule first | VCS action (git: `git -C <submodule> status`) | the checkout | nothing moves the submodule until it ends |
| `submodule at another commit` | put the submodule's commits that no branch or tag holds on a branch, and publish it | VCS action (git: `git -C <submodule> branch <branch> <sha>`, `git -C <submodule> push -u <remote> <branch>`) | the checkout | the branch holds them |
| `submodule at another commit` | move each submodule named to the commit its member records | VCS action (git: `git -C <checkout> submodule update --checkout -- <paths>`) | the checkout | the recorded commit, or a branch, a tag or a remote's copy in its store or the canonical clone's copy of it, holds the commit it stood at |
| `submodule at another commit` | record in the member, in place of the commit it records now, the one each submodule named stands at, and publish that one from the submodule: no other clone can check it out before | VCS action (git: `git -C <checkout> commit -m <message> -- <ahead>`) | the checkout | the submodule stays on its commit, and the member's commit names it |
| `submodule at another commit`, for `rwv workweave delete` | C13: commit your edits, or set them aside | `rwv workweave delete <ww> --project <project> --discard-uncommitted` | the primary | both keep edits |
| `mid-operation` | C32: finish or abandon the operation in progress first | VCS action (git: `git -C <checkout> status`) | the checkout | rwv moves nothing until it ends |
| `mid-operation`, for `rwv workweave delete` | abandon the operation in progress, then run the same `rwv workweave delete` again | VCS action (git: `git -C <checkout> rebase --abort`) | the checkout | the branch goes back to where the operation began, and the delete then judges the checkout again |
| `mid-operation`, for `rwv workweave delete` | abandon the operation in progress, then run the same `rwv workweave delete` again | VCS action (git: `git -C <checkout> merge --abort`) | the checkout | the branch goes back to where the operation began, and the delete then judges the checkout again |
| `mid-operation`, for `rwv workweave delete` | abandon the operation in progress, then run the same `rwv workweave delete` again | VCS action (git: `git -C <checkout> cherry-pick --abort`) | the checkout | the branch goes back to where the operation began, and the delete then judges the checkout again |
| `mid-operation`, for `rwv workweave delete` | abandon the operation in progress, then run the same `rwv workweave delete` again | VCS action (git: `git -C <checkout> revert --abort`) | the checkout | the branch goes back to where the operation began, and the delete then judges the checkout again |
| `mid-operation`, for `rwv workweave delete` | finish the operation in progress, then run the same `rwv workweave delete` again | VCS action (git: `git -C <checkout> rebase --continue`) | the checkout | the VCS records what you resolved, and the delete then judges the checkout again |
| `mid-operation`, for `rwv workweave delete` | finish the operation in progress, then run the same `rwv workweave delete` again | VCS action (git: `git -C <checkout> merge --continue`) | the checkout | the VCS records what you resolved, and the delete then judges the checkout again |
| `mid-operation`, for `rwv workweave delete` | finish the operation in progress, then run the same `rwv workweave delete` again | VCS action (git: `git -C <checkout> cherry-pick --continue`) | the checkout | the VCS records what you resolved, and the delete then judges the checkout again |
| `mid-operation`, for `rwv workweave delete` | finish the operation in progress, then run the same `rwv workweave delete` again | VCS action (git: `git -C <checkout> revert --continue`) | the checkout | the VCS records what you resolved, and the delete then judges the checkout again |
| `rwv.toml or rwv.lock uncommitted` | C5: record it: the lock, and `rwv.toml` as it stands | `rwv lock --commit` | a workspace with the branch checked out | records only |
| `rwv.toml or rwv.lock uncommitted`, for `rwv switch` | C30: return the project repo to a branch, or start one carrying the edits | `rwv branch create <W> --target <T>`; `rwv branch create <W> --declared` | here | moves only what alignment moves |
| `rwv.toml or rwv.lock uncommitted`, for `rwv branch create` | C30: return the project repo to a branch, or start one carrying the edits | `rwv branch create <W> --target <T>`; `rwv branch create <W> --declared` | here | moves only what alignment moves |
| `lock unresolved` | mark each conflicted path resolved once it holds what you mean | VCS action (git: `git -C <checkout> add -- <paths>`) | the checkout | marks the working files resolved as they stand; the operation is still in progress |
| `lock unresolved` | let the operation that stopped go on, committing what you marked resolved | the stopped operation's `--continue` | here | it stops again while any path is conflicted |
| `lock unresolved` | abandon the operation that stopped | `rwv abort`, against the stopped operation's workspace | here | `rwv abort` moves only what the operation moved, back to where it found it |
| `lock unresolved` | C32: finish or abandon the operation in progress first | VCS action (git: `git -C <checkout> status`) | the checkout | rwv moves nothing until it ends |
| `commit mid-operation` | mark each conflicted path resolved once it holds what you mean | VCS action (git: `git -C <checkout> add -- <paths>`) | the checkout | marks the working files resolved as they stand; the operation is still in progress |
| `commit mid-operation` | take one side for every `rwv.toml` entry both sides changed differently, and write the merge of both sides, marked resolved | the stopped operation's `--continue --keep yours` | here | it writes only over `rwv.toml` as the stop left it; one edited since, or reading as another manifest, is refused, not replaced |
| `commit mid-operation` | take one side for every `rwv.toml` entry both sides changed differently, and write the merge of both sides, marked resolved | the stopped operation's `--continue --keep incoming` | here | it writes only over `rwv.toml` as the stop left it; one edited since, or reading as another manifest, is refused, not replaced |
| `commit mid-operation` | let the operation that stopped go on, committing what you marked resolved | the stopped operation's `--continue` | here | it stops again while any path is conflicted |
| `commit mid-operation` | abandon the operation that stopped | `rwv abort`, against the stopped operation's workspace | here | `rwv abort` moves only what the operation moved, back to where it found it |
| `commit mid-operation` | C32: finish or abandon the operation in progress first | VCS action (git: `git -C <checkout> status`) | the checkout | rwv moves nothing until it ends |
| `replay differs` | keep the text merge as the VCS made it | the stopped operation's `--continue --keep text-merge` | here | writes nothing; the text merge is not judged again in this operation |
| `replay differs` | edit rwv.toml into what you mean and mark it resolved, then continue | VCS action (git: `git -C <checkout> add -- <paths>`); the stopped operation's `--continue` | the checkout | the resolved file is taken whole and not judged again |
| `replay differs` | abandon the operation that stopped | `rwv abort`, against the stopped operation's workspace | here | `rwv abort` moves only what the operation moved, back to where it found it |

**Where this sits.** [Destructive operations](../explanation/destructive-operations.md); [Sync semantics](../explanation/joints/sync-semantics.md).

### `checkout`

**Condition.** Another checkout derives from the clone a verb would delete: a workweave's, or a linked checkout added with the VCS directly.

**Why.** Deleting a clone's store takes every ref and object with it at once, for every checkout derived from it, so a live one would be left pointing at nothing.

**States.** A verb that judges a repo in one of these prints `rwv <verb>: <repo>: checkout <state>`, with what the state lists beneath it, and refuses unless its row below says it completes.

| State | Means | Refused by |
|---|---|---|
| `in another workspace` | a workweave's checkout derives from the clone, named; or the branch is checked out there, the primary's own checkout included, or was and the directory is gone, the workweave still holding it | `rwv member remove --delete`, in the primary; replay's prune of a dropped member there; `rwv branch delete`, `rwv switch` and `rwv workweave create --branch`, for a project branch checked out in another workspace; `rwv sync`, for a member branch it would move; `rwv land`, for a receiving branch, or from the primary the target |
| `in a raw linked checkout` | a linked checkout no workweave records derives from the clone, named by path; or the branch is checked out there | `rwv member remove --delete`, in the primary; replay's prune of a dropped member there; `rwv branch delete`, for a branch checked out in a raw linked checkout; `rwv land`, for a receiving branch, or from the primary the target |

**Choices.** Each state's choices print under `choices:` in this order, with a directory named where a choice does not run where the verb did. A state with no row here prints none.

| State | Choice | Spelled | Where | Keeps work because |
|---|---|---|---|---|
| `in another workspace` | C16: free the other checkout | `rwv member remove <repo> --delete` | the other checkout | removal refuses over edits |
| `in another workspace` | C16: free the other checkout | `rwv workweave delete <ww> --project <project>` | the primary | removal refuses over edits |
| `in another workspace`, for `rwv switch` | C16: free the other checkout | `rwv workweave create <new> --detach <W>` | here | removal refuses over edits |
| `in another workspace`, for `rwv workweave create` | C16: free the other checkout | `rwv workweave create <new> --detach <W>` | here | removal refuses over edits |
| `in a raw linked checkout` | C16: free the other checkout | VCS action (git: `git -C <checkout> worktree remove <worktree>`) | the checkout | removal refuses over edits |

**Where this sits.** [Clone topology](../explanation/joints/clone-topology.md).

### `push-branch`

**Condition.** A branch and the remote branch it takes in from or publishes to have each moved, or the remote has none to give.

**Why.** Taking in a branch that has commits of its own would have to discard them or tangle the two histories, and only a fast-forward does neither, so a verb that takes in stops where the histories have diverged instead of choosing for you.

**States.** A verb that judges a repo in one of these prints `rwv <verb>: <repo>: push-branch <state>`, with what the state lists beneath it, and refuses unless its row below says it completes.

| State | Means | Refused by |
|---|---|---|
| `diverged` | the branch and its upstream each hold commits the other lacks, counted on the line | `rwv pull`, for the project branch; `rwv update --remote`, for a member; `rwv update --remote --merge-upstream`, for a member branch a commit of the unpushed project range declares, checked out nowhere, whose merge as refs would conflict; `rwv branch create` and `rwv workweave create`, for a branch that would start at the tip of a branch that has diverged from its upstream; `rwv sync`, for a branch it would move, or the target, unless all the branch holds beyond its push branch is on the branch it lands on; `rwv land`, for the target or a receiving branch; `rwv push` |
| `behind` | the branch is an ancestor of its push branch, as last fetched: the remote holds commits the branch lacks | `rwv sync`, for a branch it would move; `rwv push` skips it and reports it; `rwv status` reports it |
| `ahead` | its push branch is an ancestor of the branch, as last fetched: the branch holds commits the remote lacks | nothing refuses; `rwv status` reports it; `rwv land` reports it for the branch it landed into; `rwv push` publishes it |
| `gone` | the branch takes in from a branch its remote no longer has, as last fetched, and holds commits no remote-tracking branch reaches, listed | `rwv push`, where `--repo` names it; it skips it otherwise; `rwv status` reports it |
| `foreign upstream` | the branch takes in from a branch of another name, which the subject names; a branch publishes to the branch of its own name | `rwv push`; `rwv update`, for a member it would align; `rwv status` reports it |
| `no push target` | no remote is configured for the branch to push to, and the repo has no url remote to fall back on | `rwv push`; `rwv status` reports it |
| `unconfirmed` | the last pruning fetch of the remote the branch publishes to could not complete, the cause listed; the verb needs the remote's answer and judges nothing from refs as last fetched | `rwv push` |

**Choices.** Each state's choices print under `choices:` in this order, with a directory named where a choice does not run where the verb did. A state with no row here prints none.

| State | Choice | Spelled | Where | Keeps work because |
|---|---|---|---|---|
| `diverged` | C2: merge yours and the incoming, the incoming first (commits it dropped come back, unless only its rewrite held them) | `rwv pull --merge-upstream` | a workspace with the branch checked out | a merge discards nothing; never across lineages; `rwv abort` undoes it |
| `diverged` | C3: take the incoming; yours is kept in a restore point | `rwv pull --reset-to-upstream` | a workspace with the branch checked out | restore point first |
| `diverged` | C2: merge yours and the incoming, the incoming first (commits it dropped come back, unless only its rewrite held them) | `rwv update --remote --merge-upstream --repo <m> --commit` | a workspace with the branch checked out | a merge discards nothing; never across lineages; `rwv abort` undoes it |
| `diverged` | C3: take the incoming; yours is kept in a restore point | `rwv update --remote --reset-to-upstream <repo> --commit` | a workspace with the branch checked out | restore point first |
| `diverged`, for `rwv branch create` | C34: start from this clone's `<T>` | rerun with `--at <T>` | here | starts only |
| `diverged`, for `rwv workweave create` | C34: start from this clone's `<T>` | rerun with `--at <T>` | here | starts only |
| `diverged`, for `rwv push` | republish rwv's own rebase over the push branch it rewrote | `rwv push --overwrite <repo>` | here | leased to the push branch's tip, which the `rebased` restore point holds; the restore point goes once the push lands |
| `diverged`, for `rwv sync` | republish rwv's own rebase over the push branch it rewrote | `rwv push --overwrite <repo>` | here | leased to the push branch's tip, which the `rebased` restore point holds; the restore point goes once the push lands |
| `diverged`, for `rwv update --remote` | C3: take the incoming; yours is kept in a restore point | then `rwv update --remote --reset-to-upstream <repo> --commit` | any workspace | restore point first |
| `diverged`, for `rwv update --remote` | C15: copy these commits onto `<b>` | VCS action (git: `git -C <b-checkout> cherry-pick -x <ids>`); then `rwv lock --commit`; then `rwv update --remote --reset-to-upstream <repo> --commit` | where `<b>` is checked out | a copy adds only |
| `diverged`, for `rwv update --remote` | C27: publish this commit under a branch name you choose | VCS action (git: `git -C <checkout> push <r> <sha>:refs/heads/<name>`); then `rwv update --remote --reset-to-upstream <repo> --commit` | any workspace | creates or fast-forwards |
| `behind` | C1: take in the incoming commits | `rwv pull` | any workspace | fast-forward only |
| `behind` | C1: take in the incoming commits | `rwv update --remote --repo <m>` | any workspace | fast-forward only |
| `ahead` | C7: publish it | `rwv push` | here | adds only |
| `ahead` | C7: publish it | `rwv push --repo <m>` | here | adds only |
| `ahead`, for `rwv land` | C7: publish it | `rwv push --branch <W>` | any workspace | adds only |
| `gone` | C10: name it, or adopt the remote branch you name | `rwv branch rename <new> --adopt` | here | renames or links only |
| `gone` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-branch <m> <b>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `gone` | C22: squashed, rebase-merged or on another lineage: reset yours to the target's here | `rwv sync --reset-to-target <m>` | the workspace with that feature | restore point kept; local only |
| `gone` | C9: delete what is landed | `rwv branch delete <W> --discard-unlanded` | a workspace where `<W>` is not checked out | deletes only what is landed elsewhere; local only |
| `gone` | C7: publish it | `rwv push --repo <m>` | here | adds only |
| `foreign upstream` | stop `<b>` taking in from the branch of another name | VCS action (git: `git -C <checkout> branch --unset-upstream <b>`) | any workspace | config only |
| `no push target` | record the url this repo publishes to, adding its remote | `rwv member set-url <repo> <url>` | any workspace | config only |
| `unconfirmed` | C33: look for what may be published but not yet fetched | `rwv fetch` | any workspace | downloads only |

**Where this sits.** [Sync semantics](../explanation/joints/sync-semantics.md).

### `name`

**Condition.** A name the verb was given cannot be used: another workweave already holds it, a repo already has a branch of that name holding commits, it reads as a revision where a branch belongs, it names nothing in a repo the verb read, or it is the name rwv keeps its branch records under.

**Why.** A workweave name maps to one workweave; recording a second would make every later address ambiguous, and a delete would remove whichever was found first. A branch that already holds commits under the name a create would give its checkout is work this create did not make, and starting the new branch there or somewhere else would hide or lose it. A member entry's `branch` declares the branch to track while the lock records where you are, so a commit id or release tag there leaves nothing to track. A name that resolves to nothing has no tip to read, and reading another branch in its place would answer a question nobody asked. The branch that holds the branch records is rwv's own: a weave branch of that name, or below it, would be read as records and written over by them.

**States.** A verb that judges a repo in one of these prints `rwv <verb>: <repo>: name <state>`, with what the state lists beneath it, and refuses unless its row below says it completes.

| State | Means | Refused by |
|---|---|---|
| `taken` | the project already records a workweave by this name at another path, or the directory the workweave would take is another workweave's, or holds a workweave that is not clean, was made from another parent, or holds something other than what this spelling would make; or a member's or the project repo's clone has a remote holding the name its url remote would take, with another url | `rwv workweave create`; `rwv fetch`, `rwv pull`, `rwv push`, `rwv update`, `rwv update --remote`, `rwv restore-point prune`, `rwv init`, `rwv member add`, `rwv member set-url` and `rwv member place`, for a url remote |
| `exists` | a repo already has a branch of the name the verb would give its checkout, standing at a revision other than the one the verb would start it at, which the line lists; it holds commits the verb did not put there. For a rename, the new name is a local branch of the project repo or of a member the rename would move, or a branch a remote has, as last fetched; `--adopt` takes up the remote's | `rwv workweave create`, for the branch it mints in the project repo and in each owned or fork member; `rwv branch rename`; `rwv member set-branch --new`, for a branch the member's repo already has; `rwv branch create`, for a name any repo of the workspace has, locally or on a remote as last fetched |
| `a revision` | the branch `rwv member add` would declare reads as a commit id (seven or more hex digits) or a release tag (`v2.0`, `v0.3.4-rc1`) | `rwv member add`, for the remote's default branch or, with `--new`, the branch the new repo is on; `rwv member set-branch` |
| `no-such-branch` | a branch or revision the verb was asked to read names nothing in this repo, spelled as the repo's VCS resolves it; the name is listed with the repo it is missing from, and the repos that have it are still read | `rwv log`, for a range endpoint a member lacks, and for the weave branch `--against` names; `rwv branch set-mode`, for a branch the project repo has neither locally nor on a remote as last fetched; `rwv member set-branch`, for a branch the member's repo has neither locally nor on a remote as last fetched; `rwv member pin`, for a `<rev>` the repo cannot resolve and its remote has no branch of; `rwv lock --commit` and `rwv update --remote`, for a declared branch a hand edit named that exists nowhere; `rwv switch`, for a branch the project repo lacks; `rwv branch create`, for a `--target` or `--at` that names nothing here; `rwv sync`, for the branch `--from` names, where it exists nowhere; `rwv push`, for a `--branch` that names nothing here; `rwv branch delete`, for a branch no repo of the project has; `rwv workweave create --branch`, for a branch a member has and the project repo does not; `rwv cherry-pick`, for a `<rev>` the project repo cannot resolve |
| `reserved` | the name is the one rwv keeps its branch records under, or is below it (`<records>/<name>`); no weave branch can take it | `rwv branch set-mode`, `rwv branch create`, `rwv switch`, `rwv init` and `rwv clone`; the verbs that align, lock, land or publish while the project repo is on a branch of that name; `rwv member set-branch` |
| `minted` | the project branch is the name `rwv workweave create` gave a workweave that was not given one, `<project>--<workweave>`, which is never published, and neither is its record | `rwv push` |
| `declared` | a feature would take a name that a live weave branch declares as a member's branch, the member and the declaring branches listed: the member's branch of that name is the declared branch, and a feature's own member branch cannot be it | the verbs that write, open, align or publish a feature |
| `feature` | a feature would take a name that another project's feature of that name already uses for a member both list, the project and the member named: one member branch would serve two features | the verbs that write, open, align or publish a feature; `rwv member set-branch`, for a branch a feature of that name uses |

**Choices.** Each state's choices print under `choices:` in this order, with a directory named where a choice does not run where the verb did. A state with no row here prints none.

| State | Choice | Spelled | Where | Keeps work because |
|---|---|---|---|---|
| `taken`, for `rwv workweave create` | use another name | — | here | nothing changes |
| `taken`, for `rwv workweave create` | name another directory with `--dir` | — | here | nothing changes |
| `taken`, for `rwv workweave create` | C9: delete what is landed | `rwv workweave delete <ww> --project <project>` | the primary | deletes only what is landed elsewhere; local only |
| `taken`, for `rwv member set-url` | add a remote for `<url>`, under a name no remote has | VCS action (git: `git -C <checkout> remote add <r> <url>`) | any workspace | config only |
| `taken`, for `rwv fetch` | add a remote for `<url>`, under a name no remote has | VCS action (git: `git -C <checkout> remote add <r> <url>`) | any workspace | config only |
| `taken`, for `rwv pull` | add a remote for `<url>`, under a name no remote has | VCS action (git: `git -C <checkout> remote add <r> <url>`) | any workspace | config only |
| `taken`, for `rwv restore-point prune` | add a remote for `<url>`, under a name no remote has | VCS action (git: `git -C <checkout> remote add <r> <url>`) | any workspace | config only |
| `taken`, for `rwv member add` | add a remote for `<url>`, under a name no remote has | VCS action (git: `git -C <checkout> remote add <r> <url>`) | any workspace | config only |
| `taken`, for `rwv update` | add a remote for `<url>`, under a name no remote has | VCS action (git: `git -C <checkout> remote add <r> <url>`) | any workspace | config only |
| `taken`, for `rwv init` | add a remote for `<url>`, under a name no remote has | VCS action (git: `git -C <checkout> remote add <r> <url>`) | any workspace | config only |
| `exists`, for `rwv workweave create` | use another name | — | here | nothing changes |
| `exists`, for `rwv branch create` | use another name | — | here | nothing changes |
| `exists`, for `rwv branch create` | open it | `rwv switch <W>` | here | moves only what alignment moves |
| `exists`, for `rwv workweave create` | open it | `rwv workweave create <ww> --branch <W>` | here | moves only what alignment moves |
| `exists`, for `rwv branch rename` | C10: name it, or adopt the remote branch you name | `rwv branch rename <new>` | here | renames or links only |
| `exists`, for `rwv branch rename` | C10: name it, or adopt the remote branch you name | `rwv branch rename <new> --adopt` | here | renames or links only |
| `exists`, for `rwv member set-branch` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-branch <m> <b>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `a revision` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-branch <m> <b>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `no-such-branch` | C33: look for what may be published but not yet fetched | `rwv fetch` | any workspace | downloads only |
| `no-such-branch` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-branch <m> <b> --new` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `no-such-branch` | C18: start `<m>`'s `<b>` at a commit you choose | VCS action (git: `git -C <checkout> branch <name> <sha>`); then `rwv update` | any workspace | creates only |
| `no-such-branch`, for `rwv switch` | C24: look at it without a weave branch | VCS action (git: `git -C <checkout> switch --detach <r>/<b>`) | any workspace | the commit left holds nothing unpreserved |
| `no-such-branch`, for `rwv switch` | C14: keep this work on a branch, then return to the expected branch | VCS action (git: `git -C <checkout> branch <name> <sha>`); then `rwv update` | any workspace | the branch holds the work before anything moves |
| `reserved` | C10: name it, or adopt the remote branch you name | `rwv branch rename <new>` | here | renames or links only |
| `reserved`, for `rwv member set-branch` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-branch <m> <b>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `reserved`, for `rwv branch create` | use another name | — | here | nothing changes |
| `reserved`, for `rwv switch` | use another name | — | here | nothing changes |
| `minted` | C10: name it, or adopt the remote branch you name | `rwv branch rename <new>` | here | renames or links only |
| `declared` | C10: name it, or adopt the remote branch you name | `rwv branch rename <new>` | here | renames or links only |
| `declared` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |
| `declared`, for `rwv branch create` | use another name | — | here | nothing changes |
| `feature` | C10: name it, or adopt the remote branch you name | `rwv branch rename <new>` | here | renames or links only |
| `feature` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |
| `feature`, for `rwv member set-branch` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-branch <m> <b>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `feature`, for `rwv branch create` | use another name | — | here | nothing changes |

**Where this sits.** [Alignment](../explanation/joints/alignment.md); [Workweave hierarchy](../explanation/joints/workweave-hierarchy.md); [Lock as derived](../explanation/joints/lock-as-derived.md).

### `publish`

**Condition.** `rwv push` published member repos but withheld the project repo.

**Why.** The project repo carries the lock that pins each member's commit. Publishing it while a member's push failed would advertise a commit collaborators cannot fetch, so the lock is withheld until every member it pins is published.

**States.** A verb that judges a repo in one of these prints `rwv <verb>: <repo>: publish <state>`, with what the state lists beneath it, and refuses unless its row below says it completes.

| State | Means | Refused by |
|---|---|---|
| `withheld` | the project repo was not pushed: a pin the project branch's lock holds is not reached by the remote-tracking branches that must reach it, or the remote rejected a member's push; the branches that do reach each pin, and what the remote answered, are listed | `rwv push` |
| `records rejected` | a fact: the remote the project branch publishes to refused the branch that holds the weave branches' records, and the project branch was published without its record there. What the remote answered is listed. Another machine opening the branch finds it unrecorded and is asked once how to treat it (`target` `unrecorded`) | nothing: `rwv push` reports it and publishes the branch |
| `no pin` | the project branch's lock has no entry for a member the push does not act on, so the project repo was not pushed with a lock that pins nothing there | `rwv push` |
| `target unpublished` | the feature's record names a target with no push branch on the remote the feature publishes to, so another machine reading the record would resolve the target to a branch of that name it holds, or to none; the project branch and its record were not pushed | `rwv push`, for a feature |

**Choices.** Each state's choices print under `choices:` in this order, with a directory named where a choice does not run where the verb did. A state with no row here prints none.

| State | Choice | Spelled | Where | Keeps work because |
|---|---|---|---|---|
| `withheld` | C7: publish it | `rwv push` | here | adds only |
| `withheld` | C7: publish it | `rwv push --repo <m>` | here | adds only |
| `withheld` | C7: publish it | `rwv push --branch <target>` | any workspace | adds only |
| `withheld` | C27: publish this commit under a branch name you choose | VCS action (git: `git -C <checkout> push <r> <sha>:refs/heads/<name>`) | any workspace | creates or fast-forwards |
| `withheld` | set the remote this repo publishes to | VCS action (git: `git -C <checkout> config remote.pushDefault <r>`) | any workspace | config only |
| `no pin` | C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| `target unpublished` | C7: publish it | `rwv push --branch <target>` | any workspace | adds only |
| `target unpublished` | C10: name it, or adopt the remote branch you name | `rwv branch rename <new>` | here | renames or links only |
| `target unpublished` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |

### `target`

**Condition.** A weave branch's record cannot be used: the branch has none, two writers recorded it differently, the entry does not read, its target chain returns to it, or the branch it lands into is gone; or other branches' records land into it and a delete would strand them.

**Why.** A weave branch's record is the one statement of how it is used: as feature work onto a target, or as declared. Every verb that aligns members, locks, lands or publishes reads it, and rwv picks none for a branch that has none, because a guess that is wrong fails later, about something else. A record two writers set differently keeps both values until one is chosen, an entry rwv cannot read is refused for that branch alone, and a target chain that returns to its branch could never land.

**States.** A verb that judges a repo in one of these prints `rwv <verb>: <repo>: target <state>`, with what the state lists beneath it, and refuses unless its row below says it completes.

| State | Means | Refused by |
|---|---|---|
| `no target` | the branch's record is `declared`, so it names no branch the branch lands into | `rwv branch delete`, which needs the branch whose commits should have landed, named with `--target`; `rwv land`, since a declared branch lands nowhere; `rwv sync`, where no `--from` names a branch to merge, since it takes in only a feature's target; `rwv cherry-pick`, since it ports only into a feature |
| `unrecorded` | the branch has no record here: a raw switch or rename made it, its record was never published, or it came from a remote that carries none. The branches that could be its target are listed, nearest first | `rwv lock`, `rwv update`, `rwv pull`, `rwv sync`, `rwv land` and `rwv push`, for the project repo's checked-out branch; `rwv workweave create`, for the branch it forks from; `rwv branch create`, with no spelling, for the branch it starts at, and with `--target`, for a target that has no record; `rwv activate`, for the incoming project's checked-out branch, where it shares a member with the project the weave root presents; `rwv switch` and `rwv workweave create --branch`, for a branch with no record; `rwv branch set-mode`, for a `--target` that has no record; `rwv branch delete`, with no `--target`, for a branch with no record, naming the repos that hold it |
| `conflict` | two writers recorded the branch differently and a merge kept both values, listed; the conflict stays on the machine whose merge met it | every verb that reads the branch's record on this machine, among them: `rwv push` |
| `differs` | the record a verb would give the branch differs from the one it holds, both listed: a record is replaced only by `rwv branch set-mode`; nothing on the records branch is conflicted | `rwv branch rename --adopt`, onto a name recorded otherwise |
| `unreadable` | the branch's entry on the records branch does not read as a record, with why and the rwv release that wrote it when its commit names one; other branches' entries read as usual | every verb that reads the branch's record, among them: `rwv lock` |
| `cycle` | the branch's target chain returns to it, listed from the branch | `rwv branch set-mode`, for a `--target` that would close one; every verb that reads the record of a branch a merge of records put on one, among them: `rwv branch delete` and `rwv push` |
| `gone` | the branch the record lands into exists nowhere: not as a local branch, nor on a remote as last fetched; or the record was published on a remote where that branch is not, so the local branch of that name is another branch | `rwv land` and `rwv sync`, for the target its record names, before anything moves; `rwv branch list` reports it |
| `dependents` | another branch's record names this branch as the one it lands into, one line for each such branch; deleting this one would leave that record naming a branch that is gone, and resetting it would leave that branch's work built on commits this one no longer holds | `rwv branch delete` and `rwv workweave delete`; `rwv sync --reset-to-target`, `rwv pull --reset-to-upstream` and `rwv update --remote --reset-to-upstream`, where another weave branch lands into the branch it resets; `rwv branch set-mode`, declaring this branch where such a branch holds commits of it its own target lacks; `rwv land --retire` instead records each such branch as landing into the target it landed into, and a rebase carries each along or leaves it where it stands |
| `dependent lacks the tip` | a branch whose record names this branch as the one it lands into holds work of its own built on an older commit of this branch: in the repos listed it lacks this branch's tip. A rebase of this branch replays its commits as new ones, and that branch's work would be left on the old ones, which this branch would no longer hold; where it is checked out nowhere, or where its workspace records no commit it took in, nothing says where its own work begins, so the rebase cannot carry it. Nothing moves. A dependent holding nothing of its own is carried along instead, and one whose workspace records what it took in is left where it stands, whatever it holds, for its own next `rwv sync` | `rwv sync` and `rwv land`, where it would rebase this branch; nothing moves |
| `dependent checked out elsewhere` | a branch whose record names this branch as the one it lands into is checked out where it cannot be left to take the rebase in itself: in a checkout outside a workspace, in a workspace where an operation stands, or in one that records no commit it took in for a repo the rebase moves. The rebase replays this branch's commits as new ones, and that branch's work would be left on the old ones with nothing recording where its own work begins. Nothing moves. A dependent checked out in a workspace that records what it took in is left where it stands instead, whatever it holds, and its own next `rwv sync` carries it | `rwv sync` and `rwv land`, where it would rebase this branch; nothing moves |
| `dependent on another machine` | a branch whose record names this branch as the one it lands into is here only as a remote's copy, published from another machine with its record, holding commits this branch's tip lacks: a rebase of this branch replays its commits as new ones, that work would be left on the old ones, and no verb here moves it. A copy this branch's tip already holds has landed: it is reported, not refused | `rwv sync` and `rwv land`, where it would rebase this branch; nothing moves |
| `dependent moved mid-operation` | a dependent's branch a carry composed moved after the carry read it, so what the carry composed no longer holds it: each branch and where it now stands, listed. The operation stopped before moving any dependent's branch it had not moved already | `rwv sync` and `rwv land`, as a carry moves the dependents' branches |
| `holds unlanded work` | the branch lands into a feature and holds commits of it that neither that feature's own target nor the branch the change names holds, counted in the project repo, the newest listed: that feature has not landed them, its landing rebases them into new ones, and moving the record off it would leave this branch on the old ones, past the refusal that waits for them. A record moves no commit. Once that feature has landed them they are on its target, and the change runs; a branch whose record is wrong and holds them is built on the wrong work too, and its own commits are copied onto a branch cut from the right one | `rwv branch set-mode`, where it records the branch as landing into another branch, or as declared |
| `record changed` | the checked-out branch's record differs from the one this workspace last saw it hold, and this workspace did not write the change: the old and the new value, listed, and whether the change arrived by fetch or was written in another workspace of this clone | `rwv sync` and `rwv land`, before anything moves, until the change is accepted or the old value restored; `rwv status`, `rwv update`, `rwv pull`, `rwv switch` and `rwv push` report it |
| `mode changed` | the branch the feature lands into is used another way than when the feature's record was written: its mode then and now, listed. A landing never redirects into it | `rwv land`, where the target is used another way than the feature's record says, before anything moves, until the feature is rebound or the target's mode restored |
| `member changes` | the landing would change the target's entry for a member, each changed field listed with the target's value and the feature's, remove the member, move a `dependency` or `reference` member's pin backward, or change the target's top-level `history`; a landing changes the target's entries only where they are named. Each live weave branch whose entries match the feature's is listed as a `--target` candidate | `rwv land`, where the landing would change the target's entries or top-level `history`, before anything moves, unless `--allow-member-change` names the repo: the member's path, or `projects/<p>` for the top-level `history`; and at its `--continue`, judging `rwv.toml` as the stop's resolution leaves it, unless the landing's start or the `--continue` names the repo |
| `moved mid-operation` | the target, or a branch the landing fast-forwards, moved after the landing read it, or the checkout there is on another branch, so the work composed in the source no longer fast-forwards onto it: the repo and where it now stands, listed. The landing stopped with its op record kept and the refs it already moved left as moved. Once the landing has written its target, abort cannot put the target back over what moved it, so the choice ends the landing leaving the target as it stands | `rwv land`, at the fast-forward, and at its `--continue`, since the plan no longer describes the landing |

**Choices.** Each state's choices print under `choices:` in this order, with a directory named where a choice does not run where the verb did. A state with no row here prints none.

| State | Choice | Spelled | Where | Keeps work because |
|---|---|---|---|---|
| `no target`, for `rwv branch delete` | name the branch its commits should have landed on | `rwv branch delete <W> --target <T>` | any workspace | deletes only what landed |
| `no target`, for `rwv branch delete` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| `no target`, for `rwv land` | do the work in a feature onto this branch, which lands into it | `rwv workweave create <ww>` | here | creates only |
| `no target`, for `rwv sync` | C1: take in the incoming commits | `rwv pull` | any workspace | fast-forward only |
| `no target`, for `rwv sync` | merge another weave branch's history in | `rwv sync --from <branch>` | here | rwv moves nothing until it ends |
| `no target`, for `rwv cherry-pick` | C37: port it in a feature onto this branch | `rwv branch create <W>` | here | creates only |
| `no target`, for `rwv cherry-pick` | C37: port it in a feature onto this branch | `rwv workweave create <ww>` | here | creates only |
| `unrecorded` | C33: look for what may be published but not yet fetched | `rwv fetch` | any workspace | downloads only |
| `unrecorded` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| `unrecorded` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |
| `unrecorded`, for `rwv branch delete` | name the branch its commits should have landed on | `rwv branch delete <W> --target <T>` | any workspace | deletes only what landed |
| `conflict` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| `conflict` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |
| `differs` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| `differs` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |
| `unreadable` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| `unreadable` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |
| `cycle` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| `cycle` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |
| `gone` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| `gone` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |
| `dependents` | C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) | `rwv land` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| `dependents` | C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) | `rwv land --retire` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| `dependents` | open it | `rwv workweave create <ww> --branch <W>` | here | moves only what alignment moves |
| `dependents`, for `rwv branch delete` | record `<dep>` as landing into `<T>` instead | `rwv branch set-mode <dep> feature --target <T>` | any workspace | records only, and refuses where `<dep>` holds work `<T>` lacks |
| `dependents`, for `rwv workweave delete` | record `<dep>` as landing into `<T>` instead | `rwv branch set-mode <dep> feature --target <T>` | any workspace | records only, and refuses where `<dep>` holds work `<T>` lacks |
| `dependent lacks the tip` | C36: take the target's new work in first | `rwv sync` | the dependent's workspace, on its machine | by the target's setting; `rwv abort` undoes it |
| `dependent lacks the tip` | C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) | `rwv land` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| `dependent lacks the tip` | open it | `rwv workweave create <ww> --branch <W>` | here | moves only what alignment moves |
| `dependent lacks the tip`, for `rwv sync` | merge `<T>` in for this run instead: a merge commit rewrites nothing, so every dependent stays as it stands | `rwv sync --from <T>` | here | merges only; `rwv abort` undoes it |
| `dependent checked out elsewhere` | C36: take the target's new work in first | `rwv sync` | the dependent's workspace, on its machine | by the target's setting; `rwv abort` undoes it |
| `dependent checked out elsewhere` | C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) | `rwv land` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| `dependent checked out elsewhere` | C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) | `rwv land --retire` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| `dependent checked out elsewhere` | C16: free the other checkout | `rwv workweave delete <ww> --project <project>` | the primary | removal refuses over edits |
| `dependent checked out elsewhere` | put back every ref the operation moved, then run it again from the new tips | `rwv abort`; `rwv land` | here | `rwv abort` moves only what the operation moved, from the tips it wrote; a branch someone else moved stays where they left it |
| `dependent checked out elsewhere`, for `rwv sync` | merge `<T>` in for this run instead: a merge commit rewrites nothing, so every dependent stays as it stands | `rwv sync --from <T>` | here | merges only; `rwv abort` undoes it |
| `dependent on another machine` | C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) | `rwv land` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| `dependent on another machine`, for `rwv sync` | merge `<T>` in for this run instead: a merge commit rewrites nothing, so every dependent stays as it stands | `rwv sync --from <T>` | here | merges only; `rwv abort` undoes it |
| `dependent moved mid-operation` | carry each dependent again from where it now stands, its new commits with it | `rwv sync --continue` | here | the dependents are judged again before any moves; a replay that conflicts stops as the first did |
| `dependent moved mid-operation` | put back every ref the operation moved, then run it again from the new tips | `rwv abort`; `rwv land` | here | `rwv abort` moves only what the operation moved, from the tips it wrote; a branch someone else moved stays where they left it |
| `holds unlanded work` | C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) | `rwv land` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| `holds unlanded work` | C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) | `rwv land --retire` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| `holds unlanded work` | open it | `rwv workweave create <ww> --branch <W>` | here | moves only what alignment moves |
| `record changed` | C6: align members for the checked-out branch | `rwv update` | here | moves only what alignment moves |
| `record changed` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| `record changed` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |
| `mode changed` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| `mode changed` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <T> <as>` | any workspace | records only |
| `member changes` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| `member changes` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-branch <m> <b>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `member changes` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-url <m> <url>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `member changes` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-role <m> <role>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `member changes` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-recurse-submodules <m> <bool>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `member changes` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv branch set-history <h> --repo <m>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `member changes` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv branch set-history --unset --repo <m>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `member changes` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv branch set-history <h>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `member changes` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv branch set-history --unset` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `member changes` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member add <url> --role <role>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `member changes` | C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| `member changes` | C31: land these changes too (this changes the target's entries, or its top-level setting) | `rwv land` with the flags it was run with, and `--allow-member-change <changed>` | the workspace with that feature | only named entries change; the lineage rule still judges |
| `member changes` | C31: land these changes too (this changes the target's entries, or its top-level setting) | the stopped operation's `--continue --allow-member-change <m>` | the workspace with that feature | only named entries change; the lineage rule still judges |
| `member changes` | put back every ref the operation moved, then run it again from the new tips | `rwv abort`; `rwv land` | here | `rwv abort` moves only what the operation moved, from the tips it wrote; a branch someone else moved stays where they left it |
| `moved mid-operation` | put back every ref the operation moved, then run it again from the new tips | `rwv abort`; `rwv land` with the flags the stopped landing was started with | here | `rwv abort` moves only what the operation moved, from the tips it wrote; a branch someone else moved stays where they left it |
| `moved mid-operation` | end the landing, putting back the source and leaving the target as it stands, the landing's tips in it included | `rwv abort --leave-target` | here | each tip the landing wrote in the target is kept as a restore point first where no branch reaches it |

**Where this sits.** [Records and modes](../explanation/joints/branch-records.md); [Landing](../explanation/joints/landing.md); [Workweave hierarchy](../explanation/joints/workweave-hierarchy.md); [Formats](./formats.md).

### `history`

**Condition.** Integrating work needs more than a fast-forward, and the branch it moves into records no `history` for that repo; or a run names a `history` the branch records otherwise; or the branch records `ff-only` and only a fast-forward would do.

**Why.** A branch's `rwv.toml` records how it accepts landings: `linear`, `merge` or `ff-only`, at the top level and per member. No value is the default and no role implies one, because the choice between rewriting a feature onto the target and recording a merge is the target's owners' to make, once, and every later landing follows it. A fast-forward reads no setting.

**States.** A verb that judges a repo in one of these prints `rwv <verb>: <repo>: history <state>`, with what the state lists beneath it, and refuses unless its row below says it completes.

| State | Means | Refused by |
|---|---|---|
| `contradicted` | the run names a `history` for one run, and the branch it moves into records another for this repo | `rwv sync` and `rwv land`, with a `--history` differing from the setting the target records for a repo |
| `not fast-forward` | the branch records `ff-only` for this repo, and the landing is not a fast-forward: the target has work the source has not taken in | `rwv land`, into a branch that records `ff-only` |

**Choices.** Each state's choices print under `choices:` in this order, with a directory named where a choice does not run where the verb did. A state with no row here prints none.

| State | Choice | Spelled | Where | Keeps work because |
|---|---|---|---|---|
| `contradicted` | C23: say how `<T>` accepts landings, `<h>` being `linear`, `merge` or `ff-only` | `rwv branch set-history <h>` | a workspace on `<T>` | records only |
| `contradicted` | C23: say how `<T>` accepts landings, `<h>` being `linear`, `merge` or `ff-only` | `rwv branch set-history <h> --repo <m>` | a workspace on `<T>` | records only |
| `contradicted` | integrate by the setting the branch records | rerun without `--history` | here | nothing changes |
| `not fast-forward` | C36: take the target's new work in first | `rwv sync` | the workspace with that feature | by the target's setting; `rwv abort` undoes it |

**Where this sits.** [Formats](./formats.md) states the `history` keys; [History and lineage](../explanation/joints/history-and-lineage.md).

### `protected`

**Condition.** A verb would rewrite, rename or delete a branch that other branches depend on staying where it is: a branch some live weave branch declares for a member, or the project branch whose record is `declared`.

**Why.** A declared branch is what every weave branch that declares it follows, and what a fresh clone checks out; rewriting, renaming or deleting it moves them all at once, and a rewrite can strand commits others have built on. A declared-mode project branch is protected against rewrites and the deletion of an unlanded push branch alone: a rename moves only its record, stored entries and the records that land into it, and a landed push branch deleted loses nothing.

**States.** A verb that judges a repo in one of these prints `rwv <verb>: <repo>: protected <state>`, with what the state lists beneath it, and refuses unless its row below says it completes.

| State | Means | Refused by |
|---|---|---|
| `declared` | a member's branch that some live weave branch declares, listed with the weave branches declaring it; rwv never rewrites, renames or deletes it | `rwv push --overwrite`, for a member; `rwv branch delete` and `rwv workweave delete`, with `--delete-remote` or `--delete-remote-unlanded`, for a member branch of the deleted name; `rwv sync` and `rwv land`, where carrying a dependent along would rewrite its member branch |
| `declared mode` | a project branch whose record is `declared`; rwv never rewrites it, and never deletes its unlanded push branch. Renaming it, and deleting its push branch once landed, run | `rwv push --overwrite`; `rwv branch delete --delete-remote-unlanded`, for the project repo |

**Choices.** Each state's choices print under `choices:` in this order, with a directory named where a choice does not run where the verb did. A state with no row here prints none.

| State | Choice | Spelled | Where | Keeps work because |
|---|---|---|---|---|
| `declared` | C2: merge yours and the incoming, the incoming first (commits it dropped come back, unless only its rewrite held them) | `rwv update --remote --merge-upstream --repo <m> --commit` | a workspace with the branch checked out | a merge discards nothing; never across lineages; `rwv abort` undoes it |
| `declared` | C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |
| `declared`, for `rwv sync` | C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) | `rwv land` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| `declared`, for `rwv land` | C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) | `rwv land` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| `declared mode` | C2: merge yours and the incoming, the incoming first (commits it dropped come back, unless only its rewrite held them) | `rwv pull --merge-upstream` | a workspace with the branch checked out | a merge discards nothing; never across lineages; `rwv abort` undoes it |
| `declared mode`, for `rwv branch delete` | give the line up unlanded: record it as a feature onto `<T>`, then delete it and its published copy, a restore point keeping what it held, then publish the dropped record | `rwv branch set-mode <W> feature --target <T>`; `rwv branch delete <W> --discard-unlanded --delete-remote-unlanded <repo>`; `rwv push` | any workspace | restore point kept |

**Where this sits.** [Workweave hierarchy](../explanation/joints/workweave-hierarchy.md); [Destructive operations](../explanation/destructive-operations.md).

### `port`

**Condition.** `rwv cherry-pick` cannot port the commit it was given as it stands: the commit is a merge and no parent was named to pick it against, or a member's change in it cannot be copied or carried, because it moves the member's pin backward, the commits it would copy hold a merge, or this branch does not list the member.

**Why.** A port applies what one project commit introduced, in every repo it moves, as new commits on this branch, and it ports the commit whole or not at all. Picking a merge against a parent nobody named would be a guess; copying a range that holds a merge commit by commit would flatten it; a pin moved backward is work undone, which only a revert ports; and a member this branch does not list has nowhere to go. Each line lists what the member's change holds and its port by hand, then the rerun that leaves the member out of the pick and records it as it stands.

**States.** A verb that judges a repo in one of these prints `rwv <verb>: <repo>: port <state>`, with what the state lists beneath it, and refuses unless its row below says it completes.

| State | Means | Refused by |
|---|---|---|
| `mainline` | the commit is a merge and no `-m` names the parent to pick it against, or `-m` names a parent it does not have, or names one for a commit that is no merge; its parents are listed, numbered from 1 | `rwv cherry-pick`, for a merge commit with no `-m`, an `-m` naming a parent the commit lacks, or an `-m` on a commit that is no merge, before anything moves |
| `merge in range` | the commits the member's copy would make hold a merge commit, listed with the whole range: copied commit by commit it would be flattened. A member whose new pin is a merge on the parent's pin, picked against the parent `-m` names, ports as that one merge and is not refused | `rwv cherry-pick`, for a member whose copy would hold a merge commit, before anything moves, unless `--except` names the member |
| `backward` | the commit moves the member's pin backward: the parent's pin is not an ancestor of the commit's, a diverged change included, and the commits it drops are listed | `rwv cherry-pick`, for a member whose pin the commit moves backward, a diverged change included, before anything moves, unless `--except` names the member |
| `not listed` | the commit moves the pin of a member this branch does not list | `rwv cherry-pick`, for a member the commit moves that this branch does not list, before anything moves, unless `--except` names the member |

**Choices.** Each state's choices print under `choices:` in this order, with a directory named where a choice does not run where the verb did. A state with no row here prints none.

| State | Choice | Spelled | Where | Keeps work because |
|---|---|---|---|---|
| `mainline` | C38: pick it against the parent you name, or with no `-m` where it is no merge | `rwv cherry-pick <rev> -m <n>` | here | ports only |
| `mainline` | C38: pick it against the parent you name, or with no `-m` where it is no merge | `rwv cherry-pick <rev>` | here | ports only |
| `merge in range` | C15: copy these commits onto `<b>` | VCS action (git: `git -C <checkout> cherry-pick -m 1 <ids>`); then rerun with `--except <m>` | where `<b>` is checked out | a copy adds only |
| `merge in range` | C26: merge `<pin>` in as a merge commit | VCS action (git: `git -C <checkout> merge --no-ff <pin>`); then rerun with `--except <m>` | the checkout | a merge adds only |
| `backward` | C39: undo these commits on `<b>` by new commits | VCS action (git: `git -C <checkout> revert <ids>`); then rerun with `--except <m>` | where `<b>` is checked out | a revert adds only |
| `backward` | C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit`; then rerun with `--except <m>` | here | re-pins by name; restore point for a checkout on no branch |
| `not listed` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member add <url> --role <role>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `not listed` | C40: leave `<m>` out of the pick, recording it as it stands | rerun with `--except <m>` | here | records its tip forward only |

**Where this sits.** [Lock as derived](../explanation/joints/lock-as-derived.md).

## States

Each state a kind lists has its own entry under `<kind>/<state>`, the spelling `rwv explain` takes:
`rwv explain edits/dirty`. A bare state name serves its entry when one kind has it, and otherwise
names the kinds that do. A state of a kind with an entry on
[Doctor findings](./doctor-findings.md) that is also one of that kind's finding sub-kinds has its entry
there.

### `edits/dirty`

**Means.** the checkout has uncommitted changes, listed by file

**Refused by.** `rwv sync` and `rwv land`, for a repo it would rebase or fast-forward (tracked changes only); `rwv cherry-pick`, for a repo the port moves; `rwv update --remote`, for a member it would move in its checkout; `rwv switch`, for a member it would move; `rwv lock`, for a member, without `--dirty` (tracked changes only); `rwv pull`, for project-repo files its fast-forward would overwrite; `rwv member set-role <repo> reference` and `rwv member remove --delete`; replay's prune of a dropped member; `rwv workweave delete` and `rwv land --retire`, for every checkout in the workweave; `rwv activate`, for a member the project shares with the project the weave root presents; `rwv update` and `rwv pull`, for such a member that is not aligned for a project the weave root does not present

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C13: commit your edits, or set them aside | VCS action (git: `git -C <checkout> commit --all -m <message>`, `git -C <checkout> stash push`) | the checkout | both keep edits |
| C13: commit your edits, or set them aside (for `rwv workweave delete`) | `rwv workweave delete <ww> --project <project> --discard-uncommitted` | the primary | both keep edits |
| record the checkout's commit, leaving these uncommitted edits out of the lock (for `rwv lock`) | `rwv lock --dirty` | here | the edits stay in the checkout, uncommitted |
| record the checkout's commit, leaving these uncommitted edits out of the lock (for `rwv update --remote`) | `rwv update --remote --dirty` | here | the edits stay in the checkout, uncommitted |
| commit your edits: removing the clone removes anything set aside in it (for a removal of a clone that is the repo's only store) | VCS action (git: `git -C <checkout> commit --all -m <message>`) | the checkout | the commit keeps them; the removal refuses a commit no remote has |
| move each repository listed out of the checkout: a commit or a set-aside here holds none of its files (where it lists repositories put into the checkout) | — | the checkout | it stands elsewhere, whole |
| let the repositories listed go with the checkout (where all it lists are repositories put into the checkout) | `rwv workweave delete <ww> --project <project> --discard-uncommitted` | the primary | the delete still refuses over one that holds what no remote has |
| set your edits aside: a `reference` member holds no local changes (for a member whose role is `reference`) | VCS action (git: `git -C <checkout> stash push`) | the checkout | the VCS keeps them, set aside |
| keep your edits: make the member `owned`, which holds local changes (for a member whose role is `reference`) | `rwv member set-role <m> owned` | any workspace | keeps the edits; changes the member's role |

### `edits/drift left in place`

**Means.** the checkout's branch moved without its files, by a move made in another checkout or by a bare ref update in this one, and the refresh that brings it to its commit wrote none of these paths, listed, for the reason named: a path changed after it was read or something on disk was in the way, the branch moved again, the checkout holds unresolved conflicts, or the write failed. They still hold the old tip's content, so committing them would record the move's reverse. The checkout's other edits are judged once the drift is refreshed; a landing lists them beside it, with no choice of their own until then. Where its drift cannot be read at all (no record of where the checkout stood, its branch moved to a commit that does not contain where it stood, or part of the move taken in a way its history does not show), nothing it holds is judged an edit and the one choice sets aside every difference; where only the record is missing, recording the files as standing on the tip is the other, for a checkout where no difference is the move reversed. Setting every difference aside is the choice too for a checkout no manifest lists, which `rwv doctor --fix` does not refresh. Where the checkout is stopped in a merge or copy, nothing is refreshed, since concluding it would record the move's reverse, and the one choice abandons the operation

**Refused by.** `rwv land`, for a checkout whose edits it judges, in either workspace; every verb that judges a checkout's edits

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| land again once nothing else is changing the checkout: the landing reads it afresh and refreshes what still holds the old tip | `rwv land` | here | a refresh writes only paths that still hold the old tip's content |
| land again once nothing else is changing the checkout: the landing reads it afresh and refreshes what still holds the old tip | VCS action (git: `git -C <checkout> status`); `rwv land` | here | a refresh writes only paths that still hold the old tip's content |
| refresh again once nothing else is changing the checkout: doctor reads it afresh and refreshes what still holds the old tip | `rwv doctor --fix` | the checkout's workspace | a refresh writes only paths that still hold the old tip's content |
| set aside every difference from what the checkout stands on, the edits with the move's reverse, so its files match it; take back only your own files from what was set aside afterwards | VCS action (git: `git -C <checkout> stash push`) | the checkout | what is set aside keeps every difference, edits included |
| unmark the listed paths marked to be added with no content recorded, which leaves each an untracked file, then set aside every difference from what the checkout stands on, the edits with the move's reverse, so its files match it; take back only your own files from what was set aside afterwards | VCS action (git: `git -C <checkout> restore --staged -- <paths>`, `git -C <checkout> stash push`) | the checkout | unmarking leaves each file on disk; what is set aside keeps every other difference, edits included |
| record that the checkout's files stand on its branch's tip, so every difference reads as an edit, where none of them is the branch's move reversed | `rwv doctor --fix --take-files-as-edits <checkout>` | the checkout's workspace | nothing is written to the files; a difference that is the move reversed is then judged an edit like the rest |
| abandon the operation that stopped | `rwv abort`, against the stopped operation's workspace | here | `rwv abort` moves only what the operation moved, back to where it found it |

### `edits/moved and edited`

**Means.** the checkout's branch moved without its files, by a move made in another checkout or by a bare ref update in this one, and each listed file was changed both by that move and by an uncommitted edit here, or stands where the move puts a file or directory of its own. Nothing in the checkout is refreshed or recorded while such a file stands, so the move's other files still hold the old tip's content and a commit there would record the move's reverse; the checkout's other edits get no choice of their own. The merge and the set-aside each hand the edits to the VCS against the tip the files hold, so what is merged or set aside is the edits alone

**Refused by.** every verb that judges a checkout's edits; `rwv doctor` judges it with or without `--fix`, for a checkout in either workspace; conflicted files are judged `unresolved` first

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| merge each listed file's edit onto the moved tip, refreshing the move's other files | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | the working copy and the VCS's record of it are kept as a restore point before anything is written; the VCS merges the edits as it merges local changes on a checkout, leaving a file it does not resolve conflicted |
| set the listed files' edits aside with the VCS, each taking the moved tip's content, refreshing the move's other files | `rwv doctor --fix --set-aside-edited-drift <checkout>` | the checkout's workspace | the VCS keeps the edits, each version it records included, against the tip the files held; the report prints the command that merges them back onto the moved tip |
| move out of the way what stands where the moved tip puts each listed path: a link or file where its directory goes, a directory or an untracked file, ignored or not, where its file goes; then merge each edit onto the moved tip | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | the working copy and the VCS's record of it are kept as a restore point before the merge writes anything |
| clear the mark that tells the VCS to treat each file listed in the command as unchanged, so the VCS compares it and a restore point keeps it, then merge or set aside again; the mark stays cleared | VCS action (git: `git -C <checkout> update-index --no-assume-unchanged -- <assumed>`) | the checkout | nothing is written but the VCS's mark on each file |
| clear the mark that tells the VCS to treat each file listed in the command as outside the working copy, so the VCS compares it and a restore point keeps it, then merge or set aside again; the mark stays cleared | VCS action (git: `git -C <checkout> update-index --no-skip-worktree -- <skipped>`) | the checkout | nothing is written but the VCS's mark on each file |
| clear what the VCS says stopped it, quoted in the subject, then merge again | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | the working copy and the VCS's record of it are kept as a restore point before the merge writes anything |

### `edits/unresolved`

**Means.** the checkout holds conflicted files, listed, with no operation in progress, as a merge of edits onto a moved tip leaves the files it could not resolve: each holds both versions between conflict markers, and no commit is possible until each is resolved and marked resolved

**Refused by.** every verb that judges a checkout's edits; it is judged in place of `dirty`

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| resolve each conflicted file, then mark it resolved | VCS action (git: `git -C <checkout> add -- <paths>`) | the checkout | nothing is written but what you write |

### `edits/set back`

**Means.** the merge or set-aside of edits onto a branch's moved tip pointed the checkout at the tip its files hold, named in the subject with the branch it left, and did not finish: the VCS refused the next step, its reason quoted, or the run was stopped. The checkout's commit names what the files hold, so the listed edits are the only difference from it and a commit or a set-aside made here records them and nothing of the move. Running the merge or the set-aside again carries them onto wherever the branch is then

**Refused by.** every verb that judges a checkout's edits; `rwv doctor --fix` included

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| merge each listed file's edit onto the moved tip, refreshing the move's other files | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | the working copy and the VCS's record of it are kept as a restore point before anything is written; the VCS merges the edits as it merges local changes on a checkout, leaving a file it does not resolve conflicted |
| set the listed files' edits aside with the VCS, each taking the moved tip's content, refreshing the move's other files | `rwv doctor --fix --set-aside-edited-drift <checkout>` | the checkout's workspace | the VCS keeps the edits, each version it records included, against the tip the files held; the report prints the command that merges them back onto the moved tip |
| drop what the VCS records for each listed path, each staying in the working copy, then merge again | VCS action (git: `git -C <checkout> restore --staged -- <paths>`); `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | the restore point taken before the merge holds each recorded version; dropping the record writes nothing to the working copy |
| move out of the way what stands where the moved tip puts each listed path: a link or file where its directory goes, a directory or an untracked file, ignored or not, where its file goes; then merge each edit onto the moved tip | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | the working copy and the VCS's record of it are kept as a restore point before the merge writes anything |
| once no VCS process is running in the checkout, remove the lock on the VCS's record of the checkout a killed one left, named in the subject, then merge again | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | the lock holds no work; the restore point taken before the merge holds every edit |
| check the branch it left, named in the subject, out of the other checkout the subject names, then merge again | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | nothing here is written until the merge, which keeps a restore point first |
| create the branch it left, named in the subject, again at the tip it should hold, then merge again | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | nothing here is written until the merge, which keeps a restore point first |
| clear what the VCS says stopped it, quoted in the subject, then merge again | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | the working copy and the VCS's record of it are kept as a restore point before the merge writes anything |
| clear the mark that tells the VCS to treat each file listed in the command as unchanged, so the VCS compares it and a restore point keeps it, then merge or set aside again; the mark stays cleared | VCS action (git: `git -C <checkout> update-index --no-assume-unchanged -- <assumed>`) | the checkout | nothing is written but the VCS's mark on each file |
| clear the mark that tells the VCS to treat each file listed in the command as outside the working copy, so the VCS compares it and a restore point keeps it, then merge or set aside again; the mark stays cleared | VCS action (git: `git -C <checkout> update-index --no-skip-worktree -- <skipped>`) | the checkout | nothing is written but the VCS's mark on each file |
| merge back the edits the newest set-aside kept, named last in the subject, once the checkout stands on its branch; any earlier one named there is taken back the same way, with its own id, once what the one taken back before it brought back is recorded | `rwv restore-point restore <m> <set-aside> --merge` | the checkout | the set-aside record stays until you drop it |

### `edits/carry interrupted`

**Means.** a carry of the checkout's edits onto its branch's moved tip was cut short, by a kill or by a step that failed, its reason quoted; the restore point named in the subject holds the files and the next-commit versions as they stood before it. Finishing the carry writes only what still stands as the carry left it, and turns any path changed since into a conflict; walking away puts the checkout back as the restore point holds it

**Refused by.** every verb that judges a checkout's edits; `rwv doctor --fix` included

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| merge each listed file's edit onto the moved tip, refreshing the move's other files | `rwv doctor --fix --merge-edited-drift <checkout>` | the checkout's workspace | the working copy and the VCS's record of it are kept as a restore point before anything is written; the VCS merges the edits as it merges local changes on a checkout, leaving a file it does not resolve conflicted |
| put the checkout back as the carry's restore point, named in the subject, holds it: set back, off its branch, with the edits it held before the carry | `rwv restore-point restore <m> <restore-point> --whole` | the checkout's workspace | what stands is kept as a new restore point before anything is put back |

### `edits/submodule behind`

**Means.** each listed submodule's checkout stands at an earlier commit than the one its member records, by as many commits as listed, and holds no edits of its own: the member's history moved the submodule and its checkout was not moved with it, as for a member that does not recurse into its submodules. Committing it would record the commit the checkout stands at, undoing the move

**Refused by.** every verb that judges a checkout's edits

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| move each submodule named to the commit its member records | VCS action (git: `git -C <checkout> submodule update --checkout -- <paths>`) | the checkout | the recorded commit, or a branch, a tag or a remote's copy in its store or the canonical clone's copy of it, holds the commit it stood at |
| C13: commit your edits, or set them aside (for `rwv workweave delete`) | `rwv workweave delete <ww> --project <project> --discard-uncommitted` | the primary | both keep edits |

### `edits/submodule at another commit`

**Means.** a listed submodule's checkout has commits that the one its member records lacks, or has an operation in progress, and none is listed for edits of its own: a commit was made or checked out in it, or the member moved to another commit without it. Each is listed with how many commits it is beyond the recorded one and behind it, and whether no branch, tag or remote's copy holds the one it stands at. Moving such a submodule to the recorded commit would leave its commits without a name, so that is not offered for it. Where it was the member that moved, recording the commit the submodule stands at undoes that move. A rebase, merge, cherry-pick, revert or bisect in progress in a submodule is named, and nothing else is offered until it ends

**Refused by.** every verb that judges a checkout's edits

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| finish or abandon the operation in progress in the submodule first | VCS action (git: `git -C <submodule> status`) | the checkout | nothing moves the submodule until it ends |
| put the submodule's commits that no branch or tag holds on a branch, and publish it | VCS action (git: `git -C <submodule> branch <branch> <sha>`, `git -C <submodule> push -u <remote> <branch>`) | the checkout | the branch holds them |
| move each submodule named to the commit its member records | VCS action (git: `git -C <checkout> submodule update --checkout -- <paths>`) | the checkout | the recorded commit, or a branch, a tag or a remote's copy in its store or the canonical clone's copy of it, holds the commit it stood at |
| record in the member, in place of the commit it records now, the one each submodule named stands at, and publish that one from the submodule: no other clone can check it out before | VCS action (git: `git -C <checkout> commit -m <message> -- <ahead>`) | the checkout | the submodule stays on its commit, and the member's commit names it |
| C13: commit your edits, or set them aside (for `rwv workweave delete`) | `rwv workweave delete <ww> --project <project> --discard-uncommitted` | the primary | both keep edits |

### `edits/mid-operation`

**Means.** a rebase, merge, cherry-pick, revert or bisect is in progress, named. It is the checkout's only line: where its commit stands and what it holds are the operation's until it ends

**Refused by.** `rwv sync` and `rwv land`, for a repo it would rebase or fast-forward; `rwv cherry-pick`, for a repo the port moves; `rwv workweave delete` and `rwv land --retire`, for every checkout in the workweave, whatever its discard flags; `rwv switch`, `rwv member set-branch`, `rwv member pin`, `rwv lock` and `rwv push`, for a member not where it would put it or read it; `rwv update` reports it for a member it would move, and moves the others; `rwv activate`, `rwv update` and `rwv pull`, for a shared member as `dirty` is

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C32: finish or abandon the operation in progress first | VCS action (git: `git -C <checkout> status`) | the checkout | rwv moves nothing until it ends |
| abandon the operation in progress, then run the same `rwv workweave delete` again (for `rwv workweave delete`) | VCS action (git: `git -C <checkout> rebase --abort`) | the checkout | the branch goes back to where the operation began, and the delete then judges the checkout again |
| abandon the operation in progress, then run the same `rwv workweave delete` again (for `rwv workweave delete`) | VCS action (git: `git -C <checkout> merge --abort`) | the checkout | the branch goes back to where the operation began, and the delete then judges the checkout again |
| abandon the operation in progress, then run the same `rwv workweave delete` again (for `rwv workweave delete`) | VCS action (git: `git -C <checkout> cherry-pick --abort`) | the checkout | the branch goes back to where the operation began, and the delete then judges the checkout again |
| abandon the operation in progress, then run the same `rwv workweave delete` again (for `rwv workweave delete`) | VCS action (git: `git -C <checkout> revert --abort`) | the checkout | the branch goes back to where the operation began, and the delete then judges the checkout again |
| finish the operation in progress, then run the same `rwv workweave delete` again (for `rwv workweave delete`) | VCS action (git: `git -C <checkout> rebase --continue`) | the checkout | the VCS records what you resolved, and the delete then judges the checkout again |
| finish the operation in progress, then run the same `rwv workweave delete` again (for `rwv workweave delete`) | VCS action (git: `git -C <checkout> merge --continue`) | the checkout | the VCS records what you resolved, and the delete then judges the checkout again |
| finish the operation in progress, then run the same `rwv workweave delete` again (for `rwv workweave delete`) | VCS action (git: `git -C <checkout> cherry-pick --continue`) | the checkout | the VCS records what you resolved, and the delete then judges the checkout again |
| finish the operation in progress, then run the same `rwv workweave delete` again (for `rwv workweave delete`) | VCS action (git: `git -C <checkout> revert --continue`) | the checkout | the VCS records what you resolved, and the delete then judges the checkout again |

### `edits/rwv.toml or rwv.lock uncommitted`

**Means.** the project repo's only uncommitted changes are to `rwv.toml` or `rwv.lock`, or either is not yet tracked

**Refused by.** `rwv push` and `rwv switch`; `rwv branch create`, for an `rwv.lock` where the branch starts at another commit than the checked-out one; `rwv cherry-pick`, for the project repo, before anything moves; in a detached project repo the choice is `rwv branch create`, which carries both files

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C5: record it: the lock, and `rwv.toml` as it stands | `rwv lock --commit` | a workspace with the branch checked out | records only |
| C30: return the project repo to a branch, or start one carrying the edits (for `rwv switch`) | `rwv branch create <W> --target <T>`; `rwv branch create <W> --declared` | here | moves only what alignment moves |
| C30: return the project repo to a branch, or start one carrying the edits (for `rwv branch create`) | `rwv branch create <W> --target <T>`; `rwv branch create <W> --declared` | here | moves only what alignment moves |

### `edits/lock unresolved`

**Means.** the project repo's `rwv.lock` is conflicted: a merge, rebase or copy the lock merge driver could not settle left it conflicted with both pins marked, or a driver that could not run left one side in the working file with the conflict recorded only by the VCS. Resolve it to the pins you mean and mark it resolved

**Refused by.** every verb resolved for a project, until it is resolved, among them: `rwv sync` and `rwv status`; `rwv doctor` and `rwv abort` run

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| mark each conflicted path resolved once it holds what you mean | VCS action (git: `git -C <checkout> add -- <paths>`) | the checkout | marks the working files resolved as they stand; the operation is still in progress |
| let the operation that stopped go on, committing what you marked resolved | the stopped operation's `--continue` | here | it stops again while any path is conflicted |
| abandon the operation that stopped | `rwv abort`, against the stopped operation's workspace | here | `rwv abort` moves only what the operation moved, back to where it found it |
| C32: finish or abandon the operation in progress first | VCS action (git: `git -C <checkout> status`) | the checkout | rwv moves nothing until it ends |

### `edits/commit mid-operation`

**Means.** the project repo is in the middle of a merge, rebase, cherry-pick or revert, named, with each path still conflicted listed. A commit made there now would become that operation's commit, concluding it with only what the commit carries. The operation ends by its own continue, which commits what you marked resolved, or by its abort

**Refused by.** every verb that commits the project repo: the `rwv member` and `rwv branch` setters; `rwv lock --commit` and `rwv doctor --fix`, as it commits the project repo; `rwv sync`, `rwv land`, `rwv pull`, `rwv cherry-pick` and `rwv update --remote`, as it starts; each operation's own `--continue` runs; `rwv abort` runs

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| mark each conflicted path resolved once it holds what you mean | VCS action (git: `git -C <checkout> add -- <paths>`) | the checkout | marks the working files resolved as they stand; the operation is still in progress |
| take one side for every `rwv.toml` entry both sides changed differently, and write the merge of both sides, marked resolved | the stopped operation's `--continue --keep yours` | here | it writes only over `rwv.toml` as the stop left it; one edited since, or reading as another manifest, is refused, not replaced |
| take one side for every `rwv.toml` entry both sides changed differently, and write the merge of both sides, marked resolved | the stopped operation's `--continue --keep incoming` | here | it writes only over `rwv.toml` as the stop left it; one edited since, or reading as another manifest, is refused, not replaced |
| let the operation that stopped go on, committing what you marked resolved | the stopped operation's `--continue` | here | it stops again while any path is conflicted |
| abandon the operation that stopped | `rwv abort`, against the stopped operation's workspace | here | `rwv abort` moves only what the operation moved, back to where it found it |
| C32: finish or abandon the operation in progress first | VCS action (git: `git -C <checkout> status`) | the checkout | rwv moves nothing until it ends |

### `edits/replay differs`

**Means.** under linear history the replay finished and the replayed tip's `rwv.toml` parses, but differs from the merge of the values of the merge base, the commit replayed onto and the branch's tip before the replay, each entry that differs listed; an entry both sides changed differently keeps the tip's value. Nothing is committed until the file is settled

**Refused by.** `rwv sync`, `rwv land` and `rwv pull --merge-upstream`, when it first reads what the replay produced; `rwv abort` runs

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| keep the text merge as the VCS made it | the stopped operation's `--continue --keep text-merge` | here | writes nothing; the text merge is not judged again in this operation |
| edit rwv.toml into what you mean and mark it resolved, then continue | VCS action (git: `git -C <checkout> add -- <paths>`); the stopped operation's `--continue` | the checkout | the resolved file is taken whole and not judged again |
| abandon the operation that stopped | `rwv abort`, against the stopped operation's workspace | here | `rwv abort` moves only what the operation moved, back to where it found it |

### `checkout/in another workspace`

**Means.** a workweave's checkout derives from the clone, named; or the branch is checked out there, the primary's own checkout included, or was and the directory is gone, the workweave still holding it

**Refused by.** `rwv member remove --delete`, in the primary; replay's prune of a dropped member there; `rwv branch delete`, `rwv switch` and `rwv workweave create --branch`, for a project branch checked out in another workspace; `rwv sync`, for a member branch it would move; `rwv land`, for a receiving branch, or from the primary the target

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C16: free the other checkout | `rwv member remove <repo> --delete` | the other checkout | removal refuses over edits |
| C16: free the other checkout | `rwv workweave delete <ww> --project <project>` | the primary | removal refuses over edits |
| C16: free the other checkout (for `rwv switch`) | `rwv workweave create <new> --detach <W>` | here | removal refuses over edits |
| C16: free the other checkout (for `rwv workweave create`) | `rwv workweave create <new> --detach <W>` | here | removal refuses over edits |

### `checkout/in a raw linked checkout`

**Means.** a linked checkout no workweave records derives from the clone, named by path; or the branch is checked out there

**Refused by.** `rwv member remove --delete`, in the primary; replay's prune of a dropped member there; `rwv branch delete`, for a branch checked out in a raw linked checkout; `rwv land`, for a receiving branch, or from the primary the target

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C16: free the other checkout | VCS action (git: `git -C <checkout> worktree remove <worktree>`) | the checkout | removal refuses over edits |

### `push-branch/diverged`

**Means.** the branch and its upstream each hold commits the other lacks, counted on the line

**Refused by.** `rwv pull`, for the project branch; `rwv update --remote`, for a member; `rwv update --remote --merge-upstream`, for a member branch a commit of the unpushed project range declares, checked out nowhere, whose merge as refs would conflict; `rwv branch create` and `rwv workweave create`, for a branch that would start at the tip of a branch that has diverged from its upstream; `rwv sync`, for a branch it would move, or the target, unless all the branch holds beyond its push branch is on the branch it lands on; `rwv land`, for the target or a receiving branch; `rwv push`

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C2: merge yours and the incoming, the incoming first (commits it dropped come back, unless only its rewrite held them) | `rwv pull --merge-upstream` | a workspace with the branch checked out | a merge discards nothing; never across lineages; `rwv abort` undoes it |
| C3: take the incoming; yours is kept in a restore point | `rwv pull --reset-to-upstream` | a workspace with the branch checked out | restore point first |
| C2: merge yours and the incoming, the incoming first (commits it dropped come back, unless only its rewrite held them) | `rwv update --remote --merge-upstream --repo <m> --commit` | a workspace with the branch checked out | a merge discards nothing; never across lineages; `rwv abort` undoes it |
| C3: take the incoming; yours is kept in a restore point | `rwv update --remote --reset-to-upstream <repo> --commit` | a workspace with the branch checked out | restore point first |
| C34: start from this clone's `<T>` (for `rwv branch create`) | rerun with `--at <T>` | here | starts only |
| C34: start from this clone's `<T>` (for `rwv workweave create`) | rerun with `--at <T>` | here | starts only |
| republish rwv's own rebase over the push branch it rewrote (for `rwv push`) | `rwv push --overwrite <repo>` | here | leased to the push branch's tip, which the `rebased` restore point holds; the restore point goes once the push lands |
| republish rwv's own rebase over the push branch it rewrote (for `rwv sync`) | `rwv push --overwrite <repo>` | here | leased to the push branch's tip, which the `rebased` restore point holds; the restore point goes once the push lands |
| C3: take the incoming; yours is kept in a restore point (for `rwv update --remote`) | then `rwv update --remote --reset-to-upstream <repo> --commit` | any workspace | restore point first |
| C15: copy these commits onto `<b>` (for `rwv update --remote`) | VCS action (git: `git -C <b-checkout> cherry-pick -x <ids>`); then `rwv lock --commit`; then `rwv update --remote --reset-to-upstream <repo> --commit` | where `<b>` is checked out | a copy adds only |
| C27: publish this commit under a branch name you choose (for `rwv update --remote`) | VCS action (git: `git -C <checkout> push <r> <sha>:refs/heads/<name>`); then `rwv update --remote --reset-to-upstream <repo> --commit` | any workspace | creates or fast-forwards |

### `push-branch/behind`

**Means.** the branch is an ancestor of its push branch, as last fetched: the remote holds commits the branch lacks

**Refused by.** `rwv sync`, for a branch it would move; `rwv push` skips it and reports it; `rwv status` reports it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C1: take in the incoming commits | `rwv pull` | any workspace | fast-forward only |
| C1: take in the incoming commits | `rwv update --remote --repo <m>` | any workspace | fast-forward only |

### `push-branch/ahead`

**Means.** its push branch is an ancestor of the branch, as last fetched: the branch holds commits the remote lacks

**Refused by.** nothing refuses; `rwv status` reports it; `rwv land` reports it for the branch it landed into; `rwv push` publishes it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C7: publish it | `rwv push` | here | adds only |
| C7: publish it | `rwv push --repo <m>` | here | adds only |
| C7: publish it (for `rwv land`) | `rwv push --branch <W>` | any workspace | adds only |

### `push-branch/gone`

**Means.** the branch takes in from a branch its remote no longer has, as last fetched, and holds commits no remote-tracking branch reaches, listed

**Refused by.** `rwv push`, where `--repo` names it; it skips it otherwise; `rwv status` reports it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C10: name it, or adopt the remote branch you name | `rwv branch rename <new> --adopt` | here | renames or links only |
| C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-branch <m> <b>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| C22: squashed, rebase-merged or on another lineage: reset yours to the target's here | `rwv sync --reset-to-target <m>` | the workspace with that feature | restore point kept; local only |
| C9: delete what is landed | `rwv branch delete <W> --discard-unlanded` | a workspace where `<W>` is not checked out | deletes only what is landed elsewhere; local only |
| C7: publish it | `rwv push --repo <m>` | here | adds only |

### `push-branch/foreign upstream`

**Means.** the branch takes in from a branch of another name, which the subject names; a branch publishes to the branch of its own name

**Refused by.** `rwv push`; `rwv update`, for a member it would align; `rwv status` reports it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| stop `<b>` taking in from the branch of another name | VCS action (git: `git -C <checkout> branch --unset-upstream <b>`) | any workspace | config only |

### `push-branch/no push target`

**Means.** no remote is configured for the branch to push to, and the repo has no url remote to fall back on

**Refused by.** `rwv push`; `rwv status` reports it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| record the url this repo publishes to, adding its remote | `rwv member set-url <repo> <url>` | any workspace | config only |

### `push-branch/unconfirmed`

**Means.** the last pruning fetch of the remote the branch publishes to could not complete, the cause listed; the verb needs the remote's answer and judges nothing from refs as last fetched

**Refused by.** `rwv push`

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C33: look for what may be published but not yet fetched | `rwv fetch` | any workspace | downloads only |

### `pin/off lineage`

**Means.** the repo's work is built on a commit the branch it would move into lacks: its base, the newest commit of its first-parent chain that a lock in the target's history pins or built on, or the commit its workspace recorded taking in from the target where the target was rewritten since, or one its branch took in of another branch, or landed into it, for one run, where that branch has landed in the target rewritten since, listed with the receiving branch

**Refused by.** `rwv sync`, for a member it would merge, or that would follow while the branch has dependents (one it would replay has its own commits beyond the base carried onto the branch instead); `rwv land`, for a repo it would move, and for one whose recorded take-in the target no longer holds; `rwv update --remote --merge-upstream` and `rwv pull --merge-upstream`, for a feature's member

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C22: squashed, rebase-merged or on another lineage: reset yours to the target's here | `rwv sync --reset-to-target <m>` | the workspace with that feature | restore point kept; local only |
| C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-branch <m> <b>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| C36: take the target's new work in first (for `rwv land`) | `rwv sync` | the workspace with that feature | by the target's setting; `rwv abort` undoes it |
| C3: take the incoming; yours is kept in a restore point (for `rwv update`) | `rwv update --remote --reset-to-upstream <repo> --commit` | a workspace with the branch checked out | restore point first |
| C27: publish this commit under a branch name you choose (for `rwv update`) | VCS action (git: `git -C <checkout> push <r> <sha>:refs/heads/<name>`) | any workspace | creates or fast-forwards |
| C3: take the incoming; yours is kept in a restore point (for `rwv pull`) | `rwv pull --reset-to-upstream` | a workspace with the branch checked out | restore point first |
| C27: publish this commit under a branch name you choose (for `rwv pull`) | VCS action (git: `git -C <checkout> push <r> <sha>:refs/heads/<name>`) | any workspace | creates or fast-forwards |

### `pin/taken for one run`

**Means.** the repo's branch holds commits it took in for one run from another weave branch, `<b>`, by `rwv sync --target <b>`, which the branch it would move into lacks, and `<b>` has not landed there: moved onto that branch, they would become this branch's own, and once `<b>` lands they would be old copies of its work. The commits are listed. Once `<b>` has landed, `rwv sync` carries only this branch's own commits, those beyond what it took in, onto the branch it lands into. rwv knows a landing of `<b>` that `rwv land` made in this weave, and no other: where `<b>` was squashed or rebase-merged on a host, or landed from another machine, or was abandoned, say which is true. `rwv sync --taken-landed <b>` states that it landed there, and `--taken-own <b>`, on `rwv sync` or `rwv land`, that what this branch took in of it is this branch's own

**Refused by.** `rwv sync`, for a repo it would replay onto the branch it takes in, which holds no landing of the take's branch; `rwv land`, for a repo it would move into its target, which holds no landing of the take's branch

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| land `<b>` into `<T>` first, then rerun: what this branch took in of it is then on `<T>`, and only its own commits are carried | — | nowhere | nothing changes |
| `<b>` has landed in `<T>` by a way rwv did not see (squashed or rebase-merged on a host, or landed from another machine): carry only this branch's own commits onto `<T>` | `rwv sync --taken-landed <b>` | here | what this branch held of `<b>` is kept in a restore point, which the output names; `rwv abort` undoes it |
| C22: squashed, rebase-merged or on another lineage: reset yours to the target's here | `rwv sync --reset-to-target <m>` | the workspace with that feature | restore point kept; local only |
| what this branch took in of `<b>` is its own now: let the take go, and move those commits as this branch's own (for `rwv sync`) | `rwv sync --taken-own <b>` | here | every commit moves with the branch; `rwv abort` puts the take back |
| what this branch took in of `<b>` is its own now: let the take go, and move those commits as this branch's own (for `rwv land`) | `rwv land` with the flags it was run with, and `--taken-own <b>` | here | every commit moves with the branch; `rwv abort` puts the take back |
| keep building on `<b>` until it lands: take its new work in again for one run (for `rwv sync`) | `rwv sync --target <b>` | here | by the target's setting; `rwv abort` undoes it |
| merge `<T>` in for this run instead: a merge commit rewrites nothing, so every dependent stays as it stands (for `rwv sync`) | `rwv sync --from <T>` | here | merges only; `rwv abort` undoes it |

### `pin/not on declared branch`

**Means.** the lock pins a commit that neither the member's declared branch nor its upstream reaches, so the checkout sits detached at the pin

**Refused by.** `rwv member pin`, for a commit that neither reaches; `rwv cherry-pick`, for a `dependency` or `reference` member's pin it would carry; `rwv sync`, with `--from` on a declared branch, for a member the named branch declares on another branch; `rwv land`, for a receiving branch that does not reach the target's pin, a `dependency` or `reference` member's branch that does not reach the feature's pin, or a receiving branch that does not fast-forward to the pin of a member the feature adds and put back behind its checkout; `rwv update` and `rwv status` report it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C19: wait until the PR lands or its branch is deleted, then rerun | — | nowhere | nothing changes |
| C15: copy these commits onto `<b>` | VCS action (git: `git -C <checkout> cherry-pick -x <ids>`); then `rwv lock --commit` | where `<b>` is checked out | a copy adds only |
| C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-branch <m> <branch>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| C25: pin it at a commit you choose on its declared branch (for `rwv cherry-pick`) | `rwv member pin <m> <rev> --commit`; then rerun with `--except <m>` | here | re-pins by name; restore point for a checkout on no branch |

### `pin/off remote`

**Means.** a live lock pins a commit that no remote-tracking branch of the member reaches after the pruning fetch, listed with the locks that pin it. Choices print only in a workspace whose checked-out branch's lock holds the pin: a feature's offers publishing it, a declared branch's offers publishing it where the member's checkout holds the pin, else pinning another commit; elsewhere the state is a fact and offers waiting

**Refused by.** nothing refuses; `rwv fetch` and `rwv pull` report it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C22: squashed, rebase-merged or on another lineage: reset yours to the target's here | `rwv sync --reset-to-target <m>` | the workspace with that feature | restore point kept; local only |
| C7: publish it | `rwv push --repo <m>` | here | adds only |
| C27: publish this commit under a branch name you choose | VCS action (git: `git -C <checkout> push <r> <sha>:refs/heads/<name>`) | any workspace | creates or fast-forwards |
| C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| C19: wait until the PR lands or its branch is deleted, then rerun | — | nowhere | nothing changes |

### `pin/backwards`

**Means.** recording the commit the checkout is at would move the pin to one that does not descend from the pinned commit: it is behind the pin or has diverged from it, or the pinned commit is in no ref here

**Refused by.** `rwv lock`, with or without `--repo`; `rwv update --remote`; `rwv cherry-pick`, for a member `--except` names; `rwv land` and `rwv sync`, for a member of the workspace it runs in, before anything moves; a pin moves backward only by name: `rwv member pin` moves it, as does a setter or a hand edit of the member's entry that `rwv lock --commit` commits

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| C3: take the incoming; yours is kept in a restore point (for `rwv update`) | `rwv update --remote --reset-to-upstream <repo> --commit` | a workspace with the branch checked out | restore point first |

### `pin/unmerged`

**Means.** a merge commit in the range being pushed joined two pins of one member that its parents changed, each under one declared branch, and the pushed tip pins neither merged with the other: a commit holding both. The merge and the pins are listed. A member the parents declare differently is listed and not refused. A commit at or after the merge that records re-pinning the member backward by name, to a commit reaching neither pin the merge left unmerged, waives it (`pin` waived); a commit made outside rwv records none, and a record whose old pin no parent's lock holds, or whose new pin its own lock does not, waives nothing and is listed. Before a merge: both sides changed a member's pin since their merge base, and neither pin contains the other, or one of them took back a commit both pinned; or the target removed a member whose pin the branch changed

**Refused by.** `rwv push`; `rwv land`, for a `dependency` or `reference` member whose pin the feature and the target each changed, neither containing the other or one of them taken back, and for one whose pin the feature changed and the target removed, before anything moves; `rwv sync`, for a member it would not move whose pin the branch and the target each changed, neither containing the other or one of them taken back, and for a `dependency` or `reference` member whose pin the branch changed and the target removed, before anything moves; `rwv pull --merge-upstream`, for a member whose pin one side took back and the other changed, before anything moves

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C26: merge `<pin>` in as a merge commit | VCS action (git: `git -C <checkout> merge --no-ff <pin>`) | the checkout | a merge adds only |
| C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| C11: declare a branch for it, or keep, restore or port the entry's value (for `rwv sync`) | `rwv member remove <m>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| C11: declare a branch for it, or keep, restore or port the entry's value (for `rwv land`) | `rwv member remove <m>` | a workspace with the branch checked out | re-pins by name, restore point kept |

### `pin/waived`

**Means.** a merge in the range being pushed left one member's pins unmerged, and a commit in the range at or after it, the merge's own included, records re-pinning the member backward by name to a commit that does not reach the pin the merge left. The merge, the re-pin that waived it and the verb that made it are listed. A landing that rebased the member records that re-pin in its project commit, from the commit the feature pinned to the one the rebase made of it, and is listed as such

**Refused by.** nothing refuses; `rwv push` reports it and goes on

**Choices.** None: the state prints no choice.

### `pin/would be unreachable`

**Means.** a live lock pins a commit that only the restore points being dropped reach, listed with the locks that pin it

**Refused by.** `rwv restore-point drop` and `rwv restore-point prune`; `rwv sync --reset-to-target`, where only the tip the reset moves the member off reaches a commit a live lock pins

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C7: publish it | `rwv push` | here | adds only |
| C27: publish this commit under a branch name you choose | VCS action (git: `git -C <checkout> push <r> <sha>:refs/heads/<name>`) | any workspace | creates or fast-forwards |

### `pin/held by no branch`

**Means.** a project commit of the range being pushed pins the commit named, which no branch or remote-tracking branch reaches, listed with the project commits pinning it, the restore points holding it, and the pushed tip's pin where that records a copy of it. A pin no restore point holds is not listed where a commit of the range re-pinned the member by name off it or off a commit containing it. Only the pushed tip's pins must be reached, so the push publishes the range

**Refused by.** nothing refuses; `rwv push` reports it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C27: publish this commit under a branch name you choose | VCS action (git: `git -C <checkout> push <r> <sha>:refs/heads/<name>`) | any workspace | creates or fast-forwards |

### `protected/declared`

**Means.** a member's branch that some live weave branch declares, listed with the weave branches declaring it; rwv never rewrites, renames or deletes it

**Refused by.** `rwv push --overwrite`, for a member; `rwv branch delete` and `rwv workweave delete`, with `--delete-remote` or `--delete-remote-unlanded`, for a member branch of the deleted name; `rwv sync` and `rwv land`, where carrying a dependent along would rewrite its member branch

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C2: merge yours and the incoming, the incoming first (commits it dropped come back, unless only its rewrite held them) | `rwv update --remote --merge-upstream --repo <m> --commit` | a workspace with the branch checked out | a merge discards nothing; never across lineages; `rwv abort` undoes it |
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |
| C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) (for `rwv sync`) | `rwv land` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) (for `rwv land`) | `rwv land` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |

### `protected/declared mode`

**Means.** a project branch whose record is `declared`; rwv never rewrites it, and never deletes its unlanded push branch. Renaming it, and deleting its push branch once landed, run

**Refused by.** `rwv push --overwrite`; `rwv branch delete --delete-remote-unlanded`, for the project repo

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C2: merge yours and the incoming, the incoming first (commits it dropped come back, unless only its rewrite held them) | `rwv pull --merge-upstream` | a workspace with the branch checked out | a merge discards nothing; never across lineages; `rwv abort` undoes it |
| give the line up unlanded: record it as a feature onto `<T>`, then delete it and its published copy, a restore point keeping what it held, then publish the dropped record (for `rwv branch delete`) | `rwv branch set-mode <W> feature --target <T>`; `rwv branch delete <W> --discard-unlanded --delete-remote-unlanded <repo>`; `rwv push` | any workspace | restore point kept |

### `name/taken`

**Means.** the project already records a workweave by this name at another path, or the directory the workweave would take is another workweave's, or holds a workweave that is not clean, was made from another parent, or holds something other than what this spelling would make; or a member's or the project repo's clone has a remote holding the name its url remote would take, with another url

**Refused by.** `rwv workweave create`; `rwv fetch`, `rwv pull`, `rwv push`, `rwv update`, `rwv update --remote`, `rwv restore-point prune`, `rwv init`, `rwv member add`, `rwv member set-url` and `rwv member place`, for a url remote

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| use another name (for `rwv workweave create`) | — | here | nothing changes |
| name another directory with `--dir` (for `rwv workweave create`) | — | here | nothing changes |
| C9: delete what is landed (for `rwv workweave create`) | `rwv workweave delete <ww> --project <project>` | the primary | deletes only what is landed elsewhere; local only |
| add a remote for `<url>`, under a name no remote has (for `rwv member set-url`) | VCS action (git: `git -C <checkout> remote add <r> <url>`) | any workspace | config only |
| add a remote for `<url>`, under a name no remote has (for `rwv fetch`) | VCS action (git: `git -C <checkout> remote add <r> <url>`) | any workspace | config only |
| add a remote for `<url>`, under a name no remote has (for `rwv pull`) | VCS action (git: `git -C <checkout> remote add <r> <url>`) | any workspace | config only |
| add a remote for `<url>`, under a name no remote has (for `rwv restore-point prune`) | VCS action (git: `git -C <checkout> remote add <r> <url>`) | any workspace | config only |
| add a remote for `<url>`, under a name no remote has (for `rwv member add`) | VCS action (git: `git -C <checkout> remote add <r> <url>`) | any workspace | config only |
| add a remote for `<url>`, under a name no remote has (for `rwv update`) | VCS action (git: `git -C <checkout> remote add <r> <url>`) | any workspace | config only |
| add a remote for `<url>`, under a name no remote has (for `rwv init`) | VCS action (git: `git -C <checkout> remote add <r> <url>`) | any workspace | config only |

### `name/exists`

**Means.** a repo already has a branch of the name the verb would give its checkout, standing at a revision other than the one the verb would start it at, which the line lists; it holds commits the verb did not put there. For a rename, the new name is a local branch of the project repo or of a member the rename would move, or a branch a remote has, as last fetched; `--adopt` takes up the remote's

**Refused by.** `rwv workweave create`, for the branch it mints in the project repo and in each owned or fork member; `rwv branch rename`; `rwv member set-branch --new`, for a branch the member's repo already has; `rwv branch create`, for a name any repo of the workspace has, locally or on a remote as last fetched

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| use another name (for `rwv workweave create`) | — | here | nothing changes |
| use another name (for `rwv branch create`) | — | here | nothing changes |
| open it (for `rwv branch create`) | `rwv switch <W>` | here | moves only what alignment moves |
| open it (for `rwv workweave create`) | `rwv workweave create <ww> --branch <W>` | here | moves only what alignment moves |
| C10: name it, or adopt the remote branch you name (for `rwv branch rename`) | `rwv branch rename <new>` | here | renames or links only |
| C10: name it, or adopt the remote branch you name (for `rwv branch rename`) | `rwv branch rename <new> --adopt` | here | renames or links only |
| C11: declare a branch for it, or keep, restore or port the entry's value (for `rwv member set-branch`) | `rwv member set-branch <m> <b>` | a workspace with the branch checked out | re-pins by name, restore point kept |

### `name/a revision`

**Means.** the branch `rwv member add` would declare reads as a commit id (seven or more hex digits) or a release tag (`v2.0`, `v0.3.4-rc1`)

**Refused by.** `rwv member add`, for the remote's default branch or, with `--new`, the branch the new repo is on; `rwv member set-branch`

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-branch <m> <b>` | a workspace with the branch checked out | re-pins by name, restore point kept |

### `name/no-such-branch`

**Means.** a branch or revision the verb was asked to read names nothing in this repo, spelled as the repo's VCS resolves it; the name is listed with the repo it is missing from, and the repos that have it are still read

**Refused by.** `rwv log`, for a range endpoint a member lacks, and for the weave branch `--against` names; `rwv branch set-mode`, for a branch the project repo has neither locally nor on a remote as last fetched; `rwv member set-branch`, for a branch the member's repo has neither locally nor on a remote as last fetched; `rwv member pin`, for a `<rev>` the repo cannot resolve and its remote has no branch of; `rwv lock --commit` and `rwv update --remote`, for a declared branch a hand edit named that exists nowhere; `rwv switch`, for a branch the project repo lacks; `rwv branch create`, for a `--target` or `--at` that names nothing here; `rwv sync`, for the branch `--from` names, where it exists nowhere; `rwv push`, for a `--branch` that names nothing here; `rwv branch delete`, for a branch no repo of the project has; `rwv workweave create --branch`, for a branch a member has and the project repo does not; `rwv cherry-pick`, for a `<rev>` the project repo cannot resolve

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C33: look for what may be published but not yet fetched | `rwv fetch` | any workspace | downloads only |
| C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-branch <m> <b> --new` | a workspace with the branch checked out | re-pins by name, restore point kept |
| C18: start `<m>`'s `<b>` at a commit you choose | VCS action (git: `git -C <checkout> branch <name> <sha>`); then `rwv update` | any workspace | creates only |
| C24: look at it without a weave branch (for `rwv switch`) | VCS action (git: `git -C <checkout> switch --detach <r>/<b>`) | any workspace | the commit left holds nothing unpreserved |
| C14: keep this work on a branch, then return to the expected branch (for `rwv switch`) | VCS action (git: `git -C <checkout> branch <name> <sha>`); then `rwv update` | any workspace | the branch holds the work before anything moves |

### `name/reserved`

**Means.** the name is the one rwv keeps its branch records under, or is below it (`<records>/<name>`); no weave branch can take it

**Refused by.** `rwv branch set-mode`, `rwv branch create`, `rwv switch`, `rwv init` and `rwv clone`; the verbs that align, lock, land or publish while the project repo is on a branch of that name; `rwv member set-branch`

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C10: name it, or adopt the remote branch you name | `rwv branch rename <new>` | here | renames or links only |
| C11: declare a branch for it, or keep, restore or port the entry's value (for `rwv member set-branch`) | `rwv member set-branch <m> <b>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| use another name (for `rwv branch create`) | — | here | nothing changes |
| use another name (for `rwv switch`) | — | here | nothing changes |

### `name/minted`

**Means.** the project branch is the name `rwv workweave create` gave a workweave that was not given one, `<project>--<workweave>`, which is never published, and neither is its record

**Refused by.** `rwv push`

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C10: name it, or adopt the remote branch you name | `rwv branch rename <new>` | here | renames or links only |

### `name/declared`

**Means.** a feature would take a name that a live weave branch declares as a member's branch, the member and the declaring branches listed: the member's branch of that name is the declared branch, and a feature's own member branch cannot be it

**Refused by.** the verbs that write, open, align or publish a feature

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C10: name it, or adopt the remote branch you name | `rwv branch rename <new>` | here | renames or links only |
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |
| use another name (for `rwv branch create`) | — | here | nothing changes |

### `name/feature`

**Means.** a feature would take a name that another project's feature of that name already uses for a member both list, the project and the member named: one member branch would serve two features

**Refused by.** the verbs that write, open, align or publish a feature; `rwv member set-branch`, for a branch a feature of that name uses

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C10: name it, or adopt the remote branch you name | `rwv branch rename <new>` | here | renames or links only |
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |
| C11: declare a branch for it, or keep, restore or port the entry's value (for `rwv member set-branch`) | `rwv member set-branch <m> <b>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| use another name (for `rwv branch create`) | — | here | nothing changes |

### `publish/withheld`

**Means.** the project repo was not pushed: a pin the project branch's lock holds is not reached by the remote-tracking branches that must reach it, or the remote rejected a member's push; the branches that do reach each pin, and what the remote answered, are listed

**Refused by.** `rwv push`

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C7: publish it | `rwv push` | here | adds only |
| C7: publish it | `rwv push --repo <m>` | here | adds only |
| C7: publish it | `rwv push --branch <target>` | any workspace | adds only |
| C27: publish this commit under a branch name you choose | VCS action (git: `git -C <checkout> push <r> <sha>:refs/heads/<name>`) | any workspace | creates or fast-forwards |
| set the remote this repo publishes to | VCS action (git: `git -C <checkout> config remote.pushDefault <r>`) | any workspace | config only |

### `publish/records rejected`

**Means.** a fact: the remote the project branch publishes to refused the branch that holds the weave branches' records, and the project branch was published without its record there. What the remote answered is listed. Another machine opening the branch finds it unrecorded and is asked once how to treat it (`target` `unrecorded`)

**Refused by.** nothing: `rwv push` reports it and publishes the branch

**Choices.** None: the state prints no choice.

### `publish/no pin`

**Means.** the project branch's lock has no entry for a member the push does not act on, so the project repo was not pushed with a lock that pins nothing there

**Refused by.** `rwv push`

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |

### `unparseable-project/unknown key`

**Means.** the project's `rwv.toml` holds keys it does not take, in any table at any depth, and would load without them: each a typo, or written by a newer rwv; each is listed where it stands, with the verb that writes the key it is nearest to, filled with the value written under it

**Refused by.** every verb that reads the project's `rwv.toml`; `rwv doctor` reports it instead; `rwv status` and `rwv prime` skip the project with a warning

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| remove the keys it does not take, committing only that | `rwv doctor --fix --drop-unknown-keys` | here | keeps the checkout as a restore point first; other edits stay uncommitted |

### `unparseable-project/at`

**Means.** the `rwv.toml` at the tip of a live branch the verb acts on, not the checked-out one, does not parse, with the parser's error; a commit on that branch fixes it

**Refused by.** `rwv sync`, for the target, or the branch `--from` names; `rwv land`, for the target, as the landing starts and at its `--continue`; the other verbs that act on that branch

**Choices.** None: the state prints no choice.

### `unparseable-project/mid-operation`

**Means.** the `rwv.toml` the operation's merge or replay of the project repo produced does not parse, listed with the parser's error: the two sides merged as text without a conflict into a file that is not a manifest, or a conflict in it was resolved into one. Under merge history the merge is in progress and the merged file is in the working tree, marked resolved; continuing commits it in the merge. Under linear history the replay finished and the replayed tip holds the file; continuing makes the resolved file part of that commit, which the replay wrote and nothing has published. A resolved file that parses under a working file that differs and does not parse stops here too, before anything is committed. A copy of a picked commit that stopped on `rwv.toml` commits the resolved file, which must parse

**Refused by.** `rwv sync`, `rwv land` and `rwv pull --merge-upstream`, when it first reads what the merge or replay produced, and at its `--continue` while the resolved `rwv.toml` does not parse; `rwv cherry-pick --continue`, while the resolved `rwv.toml` does not parse; `rwv abort` runs

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| edit rwv.toml until it parses, then mark it resolved | VCS action (git: `git -C <checkout> add -- <paths>`) | the checkout | marks the working file resolved as it stands; the operation is still in progress |
| let the operation go on with the resolved rwv.toml | the stopped operation's `--continue` | here | a merge commits it in the merge; a replay makes it part of the replayed tip; it stops again while the resolved file does not parse |
| abandon the operation that stopped | `rwv abort`, against the stopped operation's workspace | here | `rwv abort` moves only what the operation moved, back to where it found it |

### `unparseable-project/commit`

**Means.** the `rwv.toml` of a commit the verb reads by name does not parse, listed with the commit and the parser's error: one it copies from or compares with, or one it would check out or start a workweave at. The verb cannot tell which members the commit declares, so it moves and makes nothing; a commit is never rewritten, so nothing makes its `rwv.toml` parse

**Refused by.** `rwv cherry-pick`, for the commit it ports, before anything moves; `rwv switch`, to a commit; `rwv workweave create --at`

**Choices.** None: the state prints no choice.

### `missing-lock-merge-driver/attribute absent`

**Means.** as of the checked-out commit `rwv.lock` is not assigned the `rwv-lock` merge driver, so a merge rwv does not make merges the lock as text

**Refused by.** every verb that writes the project repo or its lock: `rwv lock`, `rwv sync`, `rwv pull`, `rwv cherry-pick` and `rwv update --remote`, before it writes anything; `rwv land`, before it writes anything, here and in the project checkout it composes onto; the `rwv member` and `rwv integration` verbs, every `rwv branch` verb but `list`, and `rwv workweave create`, `delete`, `set-link`, `set-copy` and `set-disposable`; `rwv doctor` reports it instead

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| set up the lock merge driver: rewrite the attribute line, committing only that, and replace the config | `rwv doctor --fix` | the checkout | commits only the rewritten line; other edits stay uncommitted |

### `missing-lock-merge-driver/config absent`

**Means.** the clone's config does not define the lock merge driver's command, so git merges the lock as text

**Refused by.** every verb that writes the project repo or its lock: `rwv lock`, `rwv sync`, `rwv pull`, `rwv cherry-pick` and `rwv update --remote`, before it writes anything; `rwv land`, before it writes anything, here and in the project checkout it composes onto; the `rwv member` and `rwv integration` verbs, every `rwv branch` verb but `list`, and `rwv workweave create`, `delete`, `set-link`, `set-copy` and `set-disposable`; `rwv doctor` reports it instead

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| set up the lock merge driver: rewrite the attribute line, committing only that, and replace the config | `rwv doctor --fix` | the checkout | commits only the rewritten line; other edits stay uncommitted |

### `target/no target`

**Means.** the branch's record is `declared`, so it names no branch the branch lands into

**Refused by.** `rwv branch delete`, which needs the branch whose commits should have landed, named with `--target`; `rwv land`, since a declared branch lands nowhere; `rwv sync`, where no `--from` names a branch to merge, since it takes in only a feature's target; `rwv cherry-pick`, since it ports only into a feature

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| name the branch its commits should have landed on (for `rwv branch delete`) | `rwv branch delete <W> --target <T>` | any workspace | deletes only what landed |
| C12: say how this branch is used: feature work onto `<T>`, or declared (for `rwv branch delete`) | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| do the work in a feature onto this branch, which lands into it (for `rwv land`) | `rwv workweave create <ww>` | here | creates only |
| C1: take in the incoming commits (for `rwv sync`) | `rwv pull` | any workspace | fast-forward only |
| merge another weave branch's history in (for `rwv sync`) | `rwv sync --from <branch>` | here | rwv moves nothing until it ends |
| C37: port it in a feature onto this branch (for `rwv cherry-pick`) | `rwv branch create <W>` | here | creates only |
| C37: port it in a feature onto this branch (for `rwv cherry-pick`) | `rwv workweave create <ww>` | here | creates only |

### `target/unrecorded`

**Means.** the branch has no record here: a raw switch or rename made it, its record was never published, or it came from a remote that carries none. The branches that could be its target are listed, nearest first

**Refused by.** `rwv lock`, `rwv update`, `rwv pull`, `rwv sync`, `rwv land` and `rwv push`, for the project repo's checked-out branch; `rwv workweave create`, for the branch it forks from; `rwv branch create`, with no spelling, for the branch it starts at, and with `--target`, for a target that has no record; `rwv activate`, for the incoming project's checked-out branch, where it shares a member with the project the weave root presents; `rwv switch` and `rwv workweave create --branch`, for a branch with no record; `rwv branch set-mode`, for a `--target` that has no record; `rwv branch delete`, with no `--target`, for a branch with no record, naming the repos that hold it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C33: look for what may be published but not yet fetched | `rwv fetch` | any workspace | downloads only |
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |
| name the branch its commits should have landed on (for `rwv branch delete`) | `rwv branch delete <W> --target <T>` | any workspace | deletes only what landed |

### `target/conflict`

**Means.** two writers recorded the branch differently and a merge kept both values, listed; the conflict stays on the machine whose merge met it

**Refused by.** every verb that reads the branch's record on this machine, among them: `rwv push`

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |

### `target/differs`

**Means.** the record a verb would give the branch differs from the one it holds, both listed: a record is replaced only by `rwv branch set-mode`; nothing on the records branch is conflicted

**Refused by.** `rwv branch rename --adopt`, onto a name recorded otherwise

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |

### `target/unreadable`

**Means.** the branch's entry on the records branch does not read as a record, with why and the rwv release that wrote it when its commit names one; other branches' entries read as usual

**Refused by.** every verb that reads the branch's record, among them: `rwv lock`

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |

### `target/cycle`

**Means.** the branch's target chain returns to it, listed from the branch

**Refused by.** `rwv branch set-mode`, for a `--target` that would close one; every verb that reads the record of a branch a merge of records put on one, among them: `rwv branch delete` and `rwv push`

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |

### `target/gone`

**Means.** the branch the record lands into exists nowhere: not as a local branch, nor on a remote as last fetched; or the record was published on a remote where that branch is not, so the local branch of that name is another branch

**Refused by.** `rwv land` and `rwv sync`, for the target its record names, before anything moves; `rwv branch list` reports it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |

### `target/dependents`

**Means.** another branch's record names this branch as the one it lands into, one line for each such branch; deleting this one would leave that record naming a branch that is gone, and resetting it would leave that branch's work built on commits this one no longer holds

**Refused by.** `rwv branch delete` and `rwv workweave delete`; `rwv sync --reset-to-target`, `rwv pull --reset-to-upstream` and `rwv update --remote --reset-to-upstream`, where another weave branch lands into the branch it resets; `rwv branch set-mode`, declaring this branch where such a branch holds commits of it its own target lacks; `rwv land --retire` instead records each such branch as landing into the target it landed into, and a rebase carries each along or leaves it where it stands

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) | `rwv land` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) | `rwv land --retire` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| open it | `rwv workweave create <ww> --branch <W>` | here | moves only what alignment moves |
| record `<dep>` as landing into `<T>` instead (for `rwv branch delete`) | `rwv branch set-mode <dep> feature --target <T>` | any workspace | records only, and refuses where `<dep>` holds work `<T>` lacks |
| record `<dep>` as landing into `<T>` instead (for `rwv workweave delete`) | `rwv branch set-mode <dep> feature --target <T>` | any workspace | records only, and refuses where `<dep>` holds work `<T>` lacks |

### `target/dependent lacks the tip`

**Means.** a branch whose record names this branch as the one it lands into holds work of its own built on an older commit of this branch: in the repos listed it lacks this branch's tip. A rebase of this branch replays its commits as new ones, and that branch's work would be left on the old ones, which this branch would no longer hold; where it is checked out nowhere, or where its workspace records no commit it took in, nothing says where its own work begins, so the rebase cannot carry it. Nothing moves. A dependent holding nothing of its own is carried along instead, and one whose workspace records what it took in is left where it stands, whatever it holds, for its own next `rwv sync`

**Refused by.** `rwv sync` and `rwv land`, where it would rebase this branch; nothing moves

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C36: take the target's new work in first | `rwv sync` | the dependent's workspace, on its machine | by the target's setting; `rwv abort` undoes it |
| C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) | `rwv land` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| open it | `rwv workweave create <ww> --branch <W>` | here | moves only what alignment moves |
| merge `<T>` in for this run instead: a merge commit rewrites nothing, so every dependent stays as it stands (for `rwv sync`) | `rwv sync --from <T>` | here | merges only; `rwv abort` undoes it |

### `target/dependent checked out elsewhere`

**Means.** a branch whose record names this branch as the one it lands into is checked out where it cannot be left to take the rebase in itself: in a checkout outside a workspace, in a workspace where an operation stands, or in one that records no commit it took in for a repo the rebase moves. The rebase replays this branch's commits as new ones, and that branch's work would be left on the old ones with nothing recording where its own work begins. Nothing moves. A dependent checked out in a workspace that records what it took in is left where it stands instead, whatever it holds, and its own next `rwv sync` carries it

**Refused by.** `rwv sync` and `rwv land`, where it would rebase this branch; nothing moves

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C36: take the target's new work in first | `rwv sync` | the dependent's workspace, on its machine | by the target's setting; `rwv abort` undoes it |
| C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) | `rwv land` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) | `rwv land --retire` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| C16: free the other checkout | `rwv workweave delete <ww> --project <project>` | the primary | removal refuses over edits |
| put back every ref the operation moved, then run it again from the new tips | `rwv abort`; `rwv land` | here | `rwv abort` moves only what the operation moved, from the tips it wrote; a branch someone else moved stays where they left it |
| merge `<T>` in for this run instead: a merge commit rewrites nothing, so every dependent stays as it stands (for `rwv sync`) | `rwv sync --from <T>` | here | merges only; `rwv abort` undoes it |

### `target/dependent on another machine`

**Means.** a branch whose record names this branch as the one it lands into is here only as a remote's copy, published from another machine with its record, holding commits this branch's tip lacks: a rebase of this branch replays its commits as new ones, that work would be left on the old ones, and no verb here moves it. A copy this branch's tip already holds has landed: it is reported, not refused

**Refused by.** `rwv sync` and `rwv land`, where it would rebase this branch; nothing moves

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) | `rwv land` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| merge `<T>` in for this run instead: a merge commit rewrites nothing, so every dependent stays as it stands (for `rwv sync`) | `rwv sync --from <T>` | here | merges only; `rwv abort` undoes it |

### `target/dependent moved mid-operation`

**Means.** a dependent's branch a carry composed moved after the carry read it, so what the carry composed no longer holds it: each branch and where it now stands, listed. The operation stopped before moving any dependent's branch it had not moved already

**Refused by.** `rwv sync` and `rwv land`, as a carry moves the dependents' branches

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| carry each dependent again from where it now stands, its new commits with it | `rwv sync --continue` | here | the dependents are judged again before any moves; a replay that conflicts stops as the first did |
| put back every ref the operation moved, then run it again from the new tips | `rwv abort`; `rwv land` | here | `rwv abort` moves only what the operation moved, from the tips it wrote; a branch someone else moved stays where they left it |

### `target/holds unlanded work`

**Means.** the branch lands into a feature and holds commits of it that neither that feature's own target nor the branch the change names holds, counted in the project repo, the newest listed: that feature has not landed them, its landing rebases them into new ones, and moving the record off it would leave this branch on the old ones, past the refusal that waits for them. A record moves no commit. Once that feature has landed them they are on its target, and the change runs; a branch whose record is wrong and holds them is built on the wrong work too, and its own commits are copied onto a branch cut from the right one

**Refused by.** `rwv branch set-mode`, where it records the branch as landing into another branch, or as declared

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) | `rwv land` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| C35: land `<dep>` into its target first, so its work lands there and is rewritten with it (a landed one: retire it) | `rwv land --retire` | the dependent's workspace, on its machine | nothing of `<dep>`'s is left on commits its target no longer holds |
| open it | `rwv workweave create <ww> --branch <W>` | here | moves only what alignment moves |

### `history/contradicted`

**Means.** the run names a `history` for one run, and the branch it moves into records another for this repo

**Refused by.** `rwv sync` and `rwv land`, with a `--history` differing from the setting the target records for a repo

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C23: say how `<T>` accepts landings, `<h>` being `linear`, `merge` or `ff-only` | `rwv branch set-history <h>` | a workspace on `<T>` | records only |
| C23: say how `<T>` accepts landings, `<h>` being `linear`, `merge` or `ff-only` | `rwv branch set-history <h> --repo <m>` | a workspace on `<T>` | records only |
| integrate by the setting the branch records | rerun without `--history` | here | nothing changes |

### `history/not fast-forward`

**Means.** the branch records `ff-only` for this repo, and the landing is not a fast-forward: the target has work the source has not taken in

**Refused by.** `rwv land`, into a branch that records `ff-only`

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C36: take the target's new work in first | `rwv sync` | the workspace with that feature | by the target's setting; `rwv abort` undoes it |

### `history-disagreement/disagreement`

**Means.** projects listing this member record different `history` for it on their live weave branches, each branch listed with its value

**Refused by.** nothing refuses; `rwv doctor` reports it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C11: declare a branch for it, or keep, restore or port the entry's value | `rwv branch set-history <h> --repo <m>` | a workspace with the branch checked out | re-pins by name, restore point kept |

### `target/record changed`

**Means.** the checked-out branch's record differs from the one this workspace last saw it hold, and this workspace did not write the change: the old and the new value, listed, and whether the change arrived by fetch or was written in another workspace of this clone

**Refused by.** `rwv sync` and `rwv land`, before anything moves, until the change is accepted or the old value restored; `rwv status`, `rwv update`, `rwv pull`, `rwv switch` and `rwv push` report it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C6: align members for the checked-out branch | `rwv update` | here | moves only what alignment moves |
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> declared` | any workspace | records only |

### `target/mode changed`

**Means.** the branch the feature lands into is used another way than when the feature's record was written: its mode then and now, listed. A landing never redirects into it

**Refused by.** `rwv land`, where the target is used another way than the feature's record says, before anything moves, until the feature is rebound or the target's mode restored

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <T> <as>` | any workspace | records only |

### `target/member changes`

**Means.** the landing would change the target's entry for a member, each changed field listed with the target's value and the feature's, remove the member, move a `dependency` or `reference` member's pin backward, or change the target's top-level `history`; a landing changes the target's entries only where they are named. Each live weave branch whose entries match the feature's is listed as a `--target` candidate

**Refused by.** `rwv land`, where the landing would change the target's entries or top-level `history`, before anything moves, unless `--allow-member-change` names the repo: the member's path, or `projects/<p>` for the top-level `history`; and at its `--continue`, judging `rwv.toml` as the stop's resolution leaves it, unless the landing's start or the `--continue` names the repo

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |
| C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-branch <m> <b>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-url <m> <url>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-role <m> <role>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-recurse-submodules <m> <bool>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| C11: declare a branch for it, or keep, restore or port the entry's value | `rwv branch set-history <h> --repo <m>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| C11: declare a branch for it, or keep, restore or port the entry's value | `rwv branch set-history --unset --repo <m>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| C11: declare a branch for it, or keep, restore or port the entry's value | `rwv branch set-history <h>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| C11: declare a branch for it, or keep, restore or port the entry's value | `rwv branch set-history --unset` | a workspace with the branch checked out | re-pins by name, restore point kept |
| C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member add <url> --role <role>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| C31: land these changes too (this changes the target's entries, or its top-level setting) | `rwv land` with the flags it was run with, and `--allow-member-change <changed>` | the workspace with that feature | only named entries change; the lineage rule still judges |
| C31: land these changes too (this changes the target's entries, or its top-level setting) | the stopped operation's `--continue --allow-member-change <m>` | the workspace with that feature | only named entries change; the lineage rule still judges |
| put back every ref the operation moved, then run it again from the new tips | `rwv abort`; `rwv land` | here | `rwv abort` moves only what the operation moved, from the tips it wrote; a branch someone else moved stays where they left it |

### `target/moved mid-operation`

**Means.** the target, or a branch the landing fast-forwards, moved after the landing read it, or the checkout there is on another branch, so the work composed in the source no longer fast-forwards onto it: the repo and where it now stands, listed. The landing stopped with its op record kept and the refs it already moved left as moved. Once the landing has written its target, abort cannot put the target back over what moved it, so the choice ends the landing leaving the target as it stands

**Refused by.** `rwv land`, at the fast-forward, and at its `--continue`, since the plan no longer describes the landing

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| put back every ref the operation moved, then run it again from the new tips | `rwv abort`; `rwv land` with the flags the stopped landing was started with | here | `rwv abort` moves only what the operation moved, from the tips it wrote; a branch someone else moved stays where they left it |
| end the landing, putting back the source and leaving the target as it stands, the landing's tips in it included | `rwv abort --leave-target` | here | each tip the landing wrote in the target is kept as a restore point first where no branch reaches it |

### `publish/target unpublished`

**Means.** the feature's record names a target with no push branch on the remote the feature publishes to, so another machine reading the record would resolve the target to a branch of that name it holds, or to none; the project branch and its record were not pushed

**Refused by.** `rwv push`, for a feature

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C7: publish it | `rwv push --branch <target>` | any workspace | adds only |
| C10: name it, or adopt the remote branch you name | `rwv branch rename <new>` | here | renames or links only |
| C12: say how this branch is used: feature work onto `<T>`, or declared | `rwv branch set-mode <W> feature --target <T>` | any workspace | records only |

### `alignment/on branch`

**Means.** the checkout is on a branch other than the expected one, and no commit it holds would be left on no other branch or restore point if it moved off

**Refused by.** `rwv update` reports it for a checkout it did not move, one with uncommitted changes or an operation in progress; `rwv status` reports it; `rwv activate`, for a member shared with the project the weave root presents; `rwv update` and `rwv pull`, for a member of a project the weave root does not present; `rwv update --remote`, for a member whose expected branch is checked out nowhere, since the pin it records would leave the checkout behind; `rwv sync`, for a member it would move; `rwv land`, for a member here, or in the target's workspace; `rwv cherry-pick`, for a member the port copies onto, or one `--except` names; `rwv switch`, for a member it would move; `rwv lock`, for a member it would pin; `rwv push`, for a member it would publish

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C6: align members for the checked-out branch | `rwv update` | here | moves only what alignment moves |
| C6: align members for the checked-out branch (for `rwv activate`) | `rwv activate <project> --update` | here | moves only what alignment moves |

### `alignment/on branch with stray commits`

**Means.** the checkout is on a branch other than the expected one, which is neither a declared branch nor named after a recorded weave branch, and holds the commits listed that no other branch, remote-tracking branch or restore point reaches

**Refused by.** `rwv update` reports it and leaves the checkout; `rwv status` reports it; `rwv activate`, `rwv update`, `rwv update --remote` and `rwv pull`, as `on branch` is refused; `rwv sync`, for a member it would move; `rwv land`, for a member here, or in the target's workspace; `rwv cherry-pick`, for a member the port copies onto, or one `--except` names; `rwv switch`, for a member it would move; `rwv lock`, for a member it would pin; `rwv push`, for a member it would publish

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C15: copy these commits onto `<b>` | VCS action (git: `git -C <b-checkout> cherry-pick -x <ids>`); then `rwv lock --commit` | where `<b>` is checked out | a copy adds only |
| C14: keep this work on a branch, then return to the expected branch | VCS action (git: `git -C <checkout> branch <name> <sha>`); then `rwv update` | any workspace | the branch holds the work before anything moves |

### `alignment/detached with unpushed commits`

**Means.** the checkout is detached and holds the commits listed, which no branch or remote-tracking branch reaches

**Refused by.** `rwv update` reports it and leaves the checkout; `rwv status` reports it; `rwv activate`, `rwv update` and `rwv pull`, as `on branch` is refused; `rwv sync`, for a member it would move; `rwv land`, for a member here, or in the target's workspace; `rwv cherry-pick`, for a member the port copies onto, or one `--except` names; `rwv switch`, for a member it would move; `rwv lock`, for a member it would pin; `rwv push`, for a member it would publish

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| move `<own>` forward to these commits, return to it, then run the same command again | VCS action (git: `git -C <checkout> fetch . HEAD:refs/heads/<own>`); then `rwv update` | any workspace | the branch only moves forward; a build with the jj engine prints it, with `jj bookmark set` where `jj` is on `PATH` |
| C14: keep this work on a branch, then return to the expected branch | VCS action (git: `git -C <checkout> branch <name> <sha>`); then `rwv update` | any workspace | the branch holds the work before anything moves |
| C15: copy these commits onto `<b>` | VCS action (git: `git -C <b-checkout> cherry-pick -x <ids>`); then `rwv lock --commit` | where `<b>` is checked out | a copy adds only |

### `alignment/project moved`

**Means.** the project repo is on another branch than the one the workspace last aligned its members for, which still exists, named in the subject

**Refused by.** nothing refuses at the project level; `rwv status` reports it as a fact, and each member not aligned for the checked-out branch reports its own line

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C30: return the project repo to a branch, or start one carrying the edits | `rwv switch <b>` | here | moves only what alignment moves |
| C6: align members for the checked-out branch | `rwv update` | here | moves only what alignment moves |

### `alignment/project unaligned`

**Means.** the workspace has no record of the branch it last aligned its members for, or that branch is gone

**Refused by.** `rwv status` reports it; `rwv update` records it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C6: align members for the checked-out branch | `rwv update` | here | moves only what alignment moves |

### `alignment/project detached`

**Means.** the project repo's checkout is on no branch and the workspace was not made detached; the commits it holds that no branch reaches are listed

**Refused by.** `rwv update`; `rwv branch create`, with no spelling, since it needs a checked-out branch; `rwv branch rename`, `rwv workweave create`, `rwv sync` and `rwv land`, since it needs a checked-out branch; `rwv status` reports it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| move `<own>` forward to these commits, return to it, then run the same command again | VCS action (git: `git -C <checkout> fetch . HEAD:refs/heads/<own>`, `git -C <checkout> switch <own>`) | any workspace | the branch only moves forward; a build with the jj engine prints it, with `jj bookmark set` where `jj` is on `PATH` |
| C14: keep this work on a branch, then return to the expected branch | VCS action (git: `git -C <checkout> branch <name> <sha>`); then `rwv switch <b>` | here | the branch holds the work before anything moves |
| C30: return the project repo to a branch, or start one carrying the edits | `rwv switch <b>` | here | moves only what alignment moves |
| C30: return the project repo to a branch, or start one carrying the edits | `rwv branch create <W> --target <T>`; `rwv branch create <W> --declared` | here | moves only what alignment moves |

### `port/mainline`

**Means.** the commit is a merge and no `-m` names the parent to pick it against, or `-m` names a parent it does not have, or names one for a commit that is no merge; its parents are listed, numbered from 1

**Refused by.** `rwv cherry-pick`, for a merge commit with no `-m`, an `-m` naming a parent the commit lacks, or an `-m` on a commit that is no merge, before anything moves

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C38: pick it against the parent you name, or with no `-m` where it is no merge | `rwv cherry-pick <rev> -m <n>` | here | ports only |
| C38: pick it against the parent you name, or with no `-m` where it is no merge | `rwv cherry-pick <rev>` | here | ports only |

### `port/merge in range`

**Means.** the commits the member's copy would make hold a merge commit, listed with the whole range: copied commit by commit it would be flattened. A member whose new pin is a merge on the parent's pin, picked against the parent `-m` names, ports as that one merge and is not refused

**Refused by.** `rwv cherry-pick`, for a member whose copy would hold a merge commit, before anything moves, unless `--except` names the member

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C15: copy these commits onto `<b>` | VCS action (git: `git -C <checkout> cherry-pick -m 1 <ids>`); then rerun with `--except <m>` | where `<b>` is checked out | a copy adds only |
| C26: merge `<pin>` in as a merge commit | VCS action (git: `git -C <checkout> merge --no-ff <pin>`); then rerun with `--except <m>` | the checkout | a merge adds only |

### `port/backward`

**Means.** the commit moves the member's pin backward: the parent's pin is not an ancestor of the commit's, a diverged change included, and the commits it drops are listed

**Refused by.** `rwv cherry-pick`, for a member whose pin the commit moves backward, a diverged change included, before anything moves, unless `--except` names the member

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C39: undo these commits on `<b>` by new commits | VCS action (git: `git -C <checkout> revert <ids>`); then rerun with `--except <m>` | where `<b>` is checked out | a revert adds only |
| C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit`; then rerun with `--except <m>` | here | re-pins by name; restore point for a checkout on no branch |

### `port/not listed`

**Means.** the commit moves the pin of a member this branch does not list

**Refused by.** `rwv cherry-pick`, for a member the commit moves that this branch does not list, before anything moves, unless `--except` names the member

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member add <url> --role <role>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| C40: leave `<m>` out of the pick, recording it as it stands | rerun with `--except <m>` | here | records its tip forward only |

## Tokens

### `abort-in-its-workspace`

**Condition.** `rwv abort` was typed in a workspace a landing moved, as its
target or by a checkout it moved in place there, and released at its retire, and either more than one such landing is
recorded, or the one recorded does not show its retire stopped.

**Why.** Abort typed there acts on a landing started elsewhere, so it must
know which one, and that its process has ended: a landing in its retire holds
nothing on the target, and nothing but the record's note that its retire
stopped tells a running retire from a stopped one.

**Exits.** Run the printed `rwv -C <workspace> abort`, which aborts the
landing from its own workspace, once that landing has ended.

### `adopt-path-outside-weave`

**Condition.** `rwv member add --adopt <path>` names a location under neither the
primary weave root nor, when run from a workweave, that workweave. A relative
`<path>` resolves against the directory `rwv` runs in, or the `-C`/`-w`
directory, and the location is where the path leads with every symlink in it
followed: `sym/..` climbs from the directory `sym` points to.

**Why.** The member path `--adopt` records is the clone's position under the
weave root containing it. A location outside every weave root has no such
position, so there is nothing to record.

**Exits.** Name the clone by a path inside the weave: relative to where you
run `rwv`, or absolute.

### `adopt-pool-differs`

**Condition.** A member of the incoming project sits at a path where this weave
already holds a clone of the same repository, and the incoming clone holds
something this weave's clone lacks: the commit the incoming `rwv.lock` pins, a
commit its HEAD or one of its refs names, an uncommitted edit, edits the VCS
set aside, or a restore point rwv kept.

**Why.** This weave's clone is the one both projects use from then on, and
the incoming clone, which it stands in for, is removed once the adoption ends.
Removing a clone that holds something no other place in this weave holds would
lose it, and re-pinning the incoming project to what this weave's clone holds
would rewrite its lock without being asked.

**Exits.** Bring what the refusal names into this weave's clone (fetch the
commit or branch from the incoming clone, or publish it where `rwv update`
fetches it), or let it go from the incoming clone, then run `rwv adopt` again.

### `adopt-pool-occupied`

**Condition.** A path where the incoming project puts a member holds something
else in this weave: a clone another project declares with another url, or a
directory no project here declares. `rwv adopt --continue` also refuses this way
when both the old and the new location of something it moves stand.

**Why.** One path holds one clone. rwv does not choose between two repositories
or decide what a directory it does not track is.

**Exits.** Move the occupant aside, or give one of the two members another
path, then run `rwv adopt` again.

### `adopt-shared-member`

**Condition.** A member of a project being adopted is also a member of a project
that stays in the source weave, or a project that stays there cannot be read (its
`rwv.toml` does not parse, or its folder is a link that leads nowhere), so that
nothing says whether it lists the member. Or a link of the source weave leads to
the clone in another weave. Nothing is changed.

**Why.** The clone moves with the project, so it would leave the project that
stays, or the other weave, without its member.

**Exits.** Adopt every project that lists the member in one run, as the
refusal prints: `rwv adopt <weave>/projects/<a> <weave>/projects/<b>`. Where a
project cannot be read, mend its `rwv.toml` or mount its disk. Where a link leads
into another weave, take the link away and adopt again: the member is then
missing here, and `rwv update --project <name>` clones it.

### `repository-inside-jj`

**Condition.** `rwv leave` was asked to leave a directory where jj keeps a git
repository inside its own, at `.jj/repo/store/git`.

**Why.** Leaving removes `.jj`, and every commit, branch and stash would go with
it.

**Exits.** Run `jj git colocation enable` in the directory, as the refusal
prints, which brings git's repository out to `.git`. Where another repository
already stands at `.git`, the refusal prints a line that moves the one inside
`.jj` to a place of its own instead. Then run `rwv leave` again.

### `jj-workspace-outside-git`

**Condition.** `rwv leave` was asked to leave a repository whose jj store has a
workspace that stands on disk and is no git worktree.

**Why.** Such a workspace has only jj's store. With that gone its files would
belong to no repository, and an edit there that jj had not yet read would be on
no commit.

**Exits.** In the workspace, commit what you want to keep (`jj commit`). Then
have jj forget it, in the repository: `jj workspace forget <name>`. The commits
you made there get a branch when you run `rwv leave` again, and the files stay.

### `merge-driver-not-run`

**Condition.** A merge rwv was about to make (a sync, a landing, a cherry-pick,
edits carried onto a moved branch, or a `rwv restore-point restore --merge`)
needs a merge driver: both sides changed a file whose `merge` attribute names
one that the git config defines. A build of rwv with the jj engine cannot run
it on Windows. A driver no file of the merge needs refuses nothing, and neither
does rwv's own for `rwv.lock`, which rwv merges itself there.

**Why.** On Windows such a build hands a driver the paths of its files in a
form that makes it write its result to another file. The merge would read as
clean without that result.

**Exits.** Use a build of rwv without the jj engine, which runs the driver. Or
have the file merged line by line: add `<path> !merge` to the `info/attributes`
file the refusal names, which changes no commit. Then run the command again, or
its `--continue` where the refusal says an operation is held. Take the line out
again afterwards.

### `adopt-source-not-a-project`

**Condition.** What `rwv adopt` was handed is not a project directory of another
weave's primary, `<weave>/projects/<name>`: it does not exist, holds no
`rwv.toml`, is a project of this weave, is a workweave's checkout of a project,
or the arguments name projects of more than one weave.

**Why.** The project directory is the source, as it is spelled; rwv does not
search for the weave a path might belong to.

**Exits.** Name the project directory in the other weave's primary. A project on
a remote comes from `rwv clone`; a lone clone from `rwv member add --adopt`.

### `adopt-workweave-unverified`

**Condition.** A workweave that the incoming project's workweave index lists
does not verify against its marker: it is gone, names another primary or
another project, or its marker cannot be read.

**Why.** `rwv adopt` re-points each listed workweave at this weave. One that does
not verify would be re-pointed on the strength of a stale entry.

**Exits.** For a workweave whose directory is gone: if it moved, run `rwv
doctor --fix` inside it, which records it where it stands; if it is gone, run
the printed `rwv -C <source> workweave delete <name> --project <project>`. For
any other, run the printed `rwv -C <source> doctor --fix`, which repairs the
entry. Then run `rwv adopt` again.

### `already-undone`

**Condition.** `rwv undo` was given an entry that another entry has taken back,
or nothing the entry changed stands any more.

**Why.** An undo that finds nothing to do has not done what was asked, so it does
not say that it did.

**Exits.** Nothing was changed, and nothing needs to be. To have the verb's work
back, run the `rwv undo` line the message prints: it undoes the undo.

### `ambiguous-explain-token`

**Condition.** `rwv explain` was given a sub-kind that is a sub-kind of more
than one finding kind, and [Doctor findings](./doctor-findings.md) has an entry
for it under each. `safe-to-fix` is one: `record-drift` and
`working-tree-drift` both carry it, with different repairs.

**Why.** The name means one thing under each kind, and nothing in it says
which kind you meant. Serving one of the entries would answer a question you
may not have asked.

**Exits.** Run one of the commands the refusal lists. Each names the kind
before the sub-kind, as `rwv doctor` prints a finding's token.

### `backslash-in-repo-path`

**Condition.** A repo path spells `\`.

**Why.** A member repo path is a POSIX-shaped key that becomes a directory
path on every platform. Accepting `\` would make one manifest mean two
different trees depending on the OS reading it.

**Exits.** Spell the path with `/`. This is a validation refusal — nothing was
written, so there is nothing to undo.

**Where this sits.** [Formats](./formats.md) states the path grammar.

### `branch-not-splittable`

**Condition.** `rwv member split-branch` names a member it cannot split: one
whose checkout carries, on a branch other live weave branches declare too, no
commits only the checked-out branch holds; or one whose split would have to
guess or rewrite, because those commits do not all sit after what something
else holds on the shared branch, a branch of the new name holds commits the
checkout lacks or is checked out elsewhere, the shared branch is checked out
in another workspace, or a remote's copy of the shared branch already holds
commits no lock pins. The message names each member and why.

**Why.** Splitting moves the shared branch back to where something else holds
it. Where that point is not one commit every holder agrees on, or where the
shared branch is published beyond it, moving it would pick a commit for the
operator or take commits off what others have fetched.

**Exits.** `rwv member set-branch <m> <branch> --new --at <rev>` gives the
member a branch of its own at a commit you name and leaves the shared branch
as it is. A member with nothing to split needs nothing: `rwv lock --commit`
records its commits where they are. Nothing was written by this refusal.

### `changed-since-judged`

**Condition.** A clone or workweave a removal judged changed before the removal
reached it: a commit, a branch or an edit made meanwhile.

**Why.** A removal judges everything it would destroy before it changes
anything, and reads the tree again just before it moves it out of its path. A
tree that changed in between holds something nobody judged, so it stays where
it is, untouched.

**Exits.** Run the removal again: it judges the tree as it stands, and refuses
or proceeds on what it finds there.

### `claim-left-standing`

**Condition.** A claim file whose holder no longer runs, a state-file claim or
a landing's claim on its target, was removed for the takeover, and its name
still stood when the claim budget ran out: something holds the file open.

**Why.** Windows keeps a removed file's name until every handle to it closes,
and an antivirus scanner, an indexer or a backup tool may hold one for a
moment. While the name stands no claim can be created there, so rwv tries the
removal again, backing off, for the ten-second claim budget, and then refuses
rather than trying without end. A claim whose lock is held is never removed:
it is waited on as a running holder's.

**Exits.** Close whatever holds the named file open, or wait for it to let
go, then re-run: the rerun removes the claim again.

### `claude-settings-missing`

**Condition.** `rwv setup claude` was asked to edit a settings file that does
not exist.

**Why.** The verb edits an existing settings document rather than creating
one, because creating it would mean inventing defaults for a tool rwv does not
own.

**Exits.** Run the tool once so it writes its own settings file, then re-run
`rwv setup claude`.

### `conflict-markers-left`

**Condition.** `--continue` of a `sync`, `land`, `pull`, `update --remote` or
`cherry-pick` found, in a repo the operation stopped in, a file marked resolved with
conflict-marker lines among the lines it adds. The message names each repo,
path and line.

**Why.** Marking a file resolved does not read what it holds. A resolution marked
resolved with its markers still in it would be committed into the branch, and a
landing carries it into the target for every workspace to take in. The check
reads what is recorded for the file, so the working file may differ from it.

**Exits.** Remove the marker lines, mark the file resolved again and run the verb's
`--continue`. Where a file holds such lines on purpose, name it to the same
`--continue` with `--allow-conflict-markers <path>`, relative to its repo,
repeated per path; that accepts the lines in that path for this run and no
other. `rwv abort` puts every repo back.

**Where this sits.** [Stops and abort](../explanation/joints/stops-and-abort.md).

### `conflicting-root-write`

**Condition.** `rwv activate` was asked to switch the weave root to another
project while a tool of the project it presents left a lock file as a real
file at the root, and the project's own copy differs from it with neither
version control nor rwv's record holding that copy as it stands.

**Why.** Either way of taking that file loses one of the two copies, so rwv
takes neither. Left at the root over a switch, nothing would say which project
wrote it, and the next project to surface that name would take it in as its
own. rwv keeps no record of whose a root file is; refusing the switch is what
keeps the file with the project whose tool wrote it.

**Exits.** Keep the root's copy by committing or deleting the project's, or
keep the project's by deleting the file at the weave root. Then run `rwv doctor
--fix` and re-run the switch. Nothing was changed, so there is nothing to undo.

**Where this sits.** [Weave root](../explanation/joints/weave-root.md).

### `continue-goes-on`

**Condition.** Something asked for the rest of a verb's work from its entry in the
operation log, and the entry lists only what the verb did.

**Why.** A verb adds each change to its entry just before it makes it. Cut short,
the entry does not say what was still to come. The verb's own `--continue` plans
that again from the repos as they stand.

**Exits.** Run the verb the message names with `--continue`, or take back what it
did with `rwv abort`.

### `cwd-in-inactive-project`

**Condition.** A verb that writes into its project (`member add`, `member remove`, `member set-role`,
`lock`, `fetch`, `pull`, `update`, `push`, `sync`, `land`, or `doctor
--fix`) was run from inside `projects/<name>/` at a primary weave root, with no
`--project`, while `.rwv-active` selects a different project.

**Why.** Changing into a project's directory does not select it, so the verb
would write into the active project while the directory says the other one was
meant. Writing into a project the operator did not mean is the outcome the
refusal prevents; `rwv status` and `rwv doctor` without `--fix` only read and
do not refuse, and `rwv status` warns.

**Exits.** Pass `--project <name>` naming either project to act on it from
where you are, or `rwv activate <name>` to make the directory's project the
active one. Nothing was written.

**Where this sits.** [Weave root](../explanation/joints/weave-root.md).

### `dangling-primary`

**Condition.** A workweave marker records a `primary:` path that no longer
exists.

**Why.** The marker is how a workweave knows which weave it belongs to. With
the primary gone, every path the marker implies is unresolvable, and rwv
cannot tell a moved primary from a deleted one.

**Exits.** If the weave root moved, run `rwv doctor --fix` from its new
location: the primary's workweave index still names this workweave, and
`--fix` reattaches its checkouts to the primary's clones and writes the marker
anew. If the primary is gone, deleted or left behind when the tree was copied,
the tree cannot stand on its own: a workweave's checkouts are linked to the
stores its primary holds. Its files are still there to copy from; for a weave
of your own, run `rwv clone` with the project's url in an empty directory.

**Where this sits.** [Workweave lifecycle](../explanation/joints/workweave-lifecycle.md).

### `derivation-inputs-moved`

**Condition.** An attested input changed while a generated file was being
written from it.

**Why.** rwv records what a generated file was derived from so a later read
can tell "this is current" from "this looks plausible". If an input moves
mid-write, the record would attest a derivation that never happened as a whole.

**Exits.** Re-run the verb. The write was abandoned rather than half-recorded,
so the previous state is intact.

**Where this sits.** [File ownership](../explanation/joints/file-ownership.md).

### `dropped-repo-has-unique-commits`

**Condition.** A checkout being dropped from the lock, or deleted by `rwv
member remove --delete`, carries work no other clone reaches. In the primary
weave, where the clone is the repo's only store, that is anything the store
holds whose commits no remote-tracking branch of a remote it has reaches,
each named: a branch, a tag, a [restore point](../explanation/destructive-operations.md),
an operation's starting state, edits the VCS set aside, a checked-out commit on
no branch, or a commit on no branch that the VCS lists all the same (jj: one on no
bookmark). Every nested store the removal removes is asked the same,
a submodule's, checked out or not, and that of a repository somebody cloned or
made inside the checkout, in an ignored directory too: each inside the clone,
and each a workweave's checkout keeps, which `rwv workweave delete` and `rwv
land --retire` remove too. Edits and untracked files in one count as its commits do.
Each is one line: the path of the nested repository, or, for a store with no checkout,
the store's path; then how many commits, how many edited and untracked files, the first
few by name, or why it could not be read. The remotes are asked first, so the comparison
is with what they hold now (those of a clone made inside the checkout only for what its
last fetch does not account for), and what a ref of a remote names, a tag's commit included, is
that remote's; a remote that does not answer is
[`remotes-unconfirmed`](#remotes-unconfirmed). In a workweave, it is also a
worktree tip the canonical clone does not contain.

**Why.** Dropping a repo removes its checkout. If it holds the only copy of
some work, removal destroys it, and no `rwv abort` recovers work that was
never anywhere else. A restore point and a set-aside edit are the only copy by
construction, so they count.

**Exits.** Where the refusal says that no repository stands now where a remote of
this machine is, mount its disk or bring the folder back, and run the same line
again; only where the folder is gone for good, let go of what is listed with
`--discard-unpublished`. Move a clone somebody made inside the checkout out of it:
nothing of it goes then. Push the commits to their remote, or merge them somewhere that
survives; take back edits set aside and commit them; put a commit on no branch
on one with the VCS's own line, which the refusal prints; then re-run `rwv member
remove --delete`. Where the project lists the repo, `rwv push` publishes its
branches; where it no longer does (a member dropped from the lock, or a clone
`rwv member remove --delete` names that the project does not list), `rwv push`
does not reach it, and the refusal prints the VCS's own line publishing each
branch it names. `rwv restore-point list` shows the
restore points and what each holds; `rwv restore-point drop <repo> <name>` drops the ones that are
not wanted; the refusal prints that line with the restore points it names. `rwv
doctor --fix` keeps a starting state no operation holds as a restore point. Other
work that is genuinely unwanted is deleted with the VCS (the branch or tag
deleted, the set-aside edits dropped), so the loss is a deliberate act, or
let go whole with `--discard-unpublished` (`rwv member remove <repo> --delete
--discard-unpublished`, `rwv workweave delete <name> --discard-unpublished`,
`rwv land --continue --discard-unpublished`), which lists what went and keeps no
restore point of it, the edits in a nested repository included; the
refusal prints the line for the verb that met it, with the flags that run was given.
Where the repositories inside a checkout could not be listed, the refusal names what did
not read: mend it, or let it go with the same flag. A directory that is only closed to its
owner is opened and listed; another user's refuses as
[`unremovable-entries`](#unremovable-entries). A retire this refuses
leaves the landing done and the workweave in place, and `rwv land
--continue` retires it once nothing refuses. A
landing or sync whose prune this refuses still completes and prints the
checkout it kept, why, and the removal that takes it later, `rwv -C <ws>
member remove <repo> --delete`; a sync then exits 1. Re-running it will not
prune the checkout.

**Where this sits.** [Destructive operations](../explanation/destructive-operations.md).

### `integration-swap-unavailable`

**Condition.** `rwv integration swap <from> <to>` was asked of two integrations
that are not rivals, or of two of which neither is enabled.

**Why.** A swap replaces an integration by one that drives the same members with
a different tool, so it has a rival to turn off and one to turn on. Two
integrations that do not compete have nothing to replace, and with neither on
there is no incumbent whose files would give way.

**Exits.** Turn an integration on or off by itself with
`rwv integration set-enabled <name> <true|false>`.

**Where this sits.** [Integrations](../reference/integrations/index.md).

### `no-operation-log`

**Condition.** `rwv undo` was run by an rwv that writes no operation log.

**Why.** An undo puts back what the log says a verb changed. Only an rwv built
with the `jj-engine` feature writes the log, so without it nothing says what to
put back, and rwv does not guess it from the repos.

**Exits.** For a verb that stopped part way, `rwv abort` needs no log. For one
that finished, the VCS's own record of each branch says where it stood before
(git: `git reflog <branch>`), repo by repo; `rwv restore-point list` lists what
rwv kept. A build with the feature undoes the verbs it runs itself, not those run
before it.

### `no-such-log-entry`

**Condition.** The id given to `rwv undo` names no entry of the operation log of
this weave.

**Why.** Entries are kept for 30 days and belong to one weave. rwv takes the
whole id only: part of one could name another verb than the one meant.

**Exits.** `rwv undo --list` prints the id of every entry there is.

### `not-undone`

**Condition.** `rwv undo` came to a verb that rwv does not take back: the newest
one run in this workspace, or the one whose id it was given.

**Why.** Its entry says that it ran, not what it changed. Taking back the verb
before it would leave the newest one standing, which is not what an undo right
after it asks for.

**Exits.** Nothing was changed. The message names the verb and why it is not
undone. To take back the verb before it all the same, run the `rwv undo <id>` line
it prints. To take back this one, do the reverse with rwv's own verbs: `rwv member
remove` after a `rwv member add`, for one.

### `nothing-to-undo`

**Condition.** `rwv undo` was run without an entry, and no finished verb this
workspace ran is left to take back.

**Why.** Without an id, `rwv undo` takes back only what was run in this
workspace. A verb another workspace ran may have changed something here, a landing
for one, and undoing that changes the other workspace too, so it is asked for by
name.

**Exits.** Where the message names an entry, run the line it prints. Else `rwv
undo --list` lists all of them.

### `remotes-unconfirmed`

**Condition.** Removing a checkout would destroy a store — the clone in the
primary weave, or a store nested in it or in a workweave's checkout — and one of that store's remotes did not answer: it is
offline, gone, or refused. A clone somebody made inside a checkout is asked about only
for a commit or a tag that no branch it last fetched has; the clones of a checkout have 20
seconds for all their remotes together, and nobody is prompted for a password.

**Why.** Whether the store holds what no remote has is read against what the
remotes hold now. A remote that does not answer leaves that unknowable, and
what it held as last fetched may no longer be there. The refusal does not say that
anything would be lost: rwv could not ask.

**Exits.** Run the removal again once the remote answers. For a clone whose remote
needs longer or wants a password, run the fetch the refusal prints, then the removal
again. To remove the
member and keep its clone on disk, run `rwv member remove <repo>` without
`--delete`. For a remote gone for good, `--discard-unpublished` removes the
store judged against the remote as last fetched; the refusal lists what the
store holds against it before any consent, and prints the line for the verb
that met it. A submodule that holds only what it fetched, nothing made
or set aside in it, is not asked and never meets this. A landing or sync that meets this skips the prune, keeps the
checkout, and prints both removals.

**Where this sits.** [Destructive operations](../explanation/destructive-operations.md).

### `empty-selector-pattern`

**Condition.** `--repo re:` or `--repo glob:` was given with nothing after the
prefix.

**Why.** An empty pattern matches everything or nothing depending on the
engine, and a repo subset that silently means "all" is the shape that runs a
destructive verb over the whole weave.

**Exits.** Supply a pattern, or drop `--repo` entirely to mean all repos
explicitly.

### `filesystem-without-exclusive-publish`

**Condition.** The filesystem under a workspace or clone makes neither a hard
link nor a rename that refuses an occupied target, so rwv cannot publish its
operation records and claims there exclusively. The refusal names the file,
the filesystem as the OS reports it, and the error each call returned.

**Why.** An operation record, a lease and a claim are each written whole into
a temporary file and published in one step that fails if something is already
there: two processes racing for one find exactly one winner, and a reader sees
nothing or the whole file. rwv publishes by hard link, and where the
filesystem makes none (FAT and exFAT on Linux, some FUSE and SMB mounts), by a
rename that does not replace. Creating the file and then writing it would be
exclusive but not whole: a process killed between the two leaves an empty
record that every later operation refuses.

Before its first write an operation tries both modes in each directory it
already knows it will write to: the workspaces it records and leases, the
project clone's store for a landing, and for `rwv workweave create` the store
and the directory the workweave goes in. Refused there, it has written
nothing. A workspace it learns of only later, such as a landing's target or a
workspace it moves in place, is refused when it is leased, and whatever the
operation wrote before that is taken back.

**Exits.** Move what holds the directory the refusal names (a workspace, or
the project clone whose store it is) to a filesystem that makes hard links
(ext4, XFS, Btrfs, APFS, NTFS) or a no-replace rename, then re-run.

### `foreign-clone-at-placement`

**Condition.** `rwv member add <url>` (or shorthand) for a repo the manifest does not
list yet places at a path that already holds a clone whose configured
`origin` URL is not equivalent to the one given, or that has no `origin` at
all.

**Why.** A clone already at the placement stands in for the one `add` would
make only when it is a clone of that URL. Registering any other clone under
the URL given would record a remote the checkout does not track. The
comparison reads the configured URL, not one a `url.<base>.insteadOf` rule
rewrites, and treats a `file://` URL as equal to the path it encodes.

**Exits.** Register the existing clone under the URL it records with `rwv member add
--adopt <path>`, or move it aside and re-run the add. Nothing was written.

### `foreign-clone-in-workweave`

**Condition.** `rwv member add --adopt <path>`, run from a workweave, names a
location inside the workweave that holds a clone of its own rather than a
worktree of the primary's clone at the same member path.

**Why.** `--adopt` registers the canonical clone under the primary weave root,
and the workweave gets a worktree of it. Registering the primary's copy while
`<path>` names a different clone would adopt something other than what was
pointed at.

**Exits.** Move the clone to its member path under the primary weave root and
name it there, or name the primary's clone directly. Nothing was written.

### `foreign-tip`

**Condition.** `rwv abort` planned its restore and something blocks the plan: a
branch gone or checked out where abort may not move it, a landing's target that
something other than the landing moved since, a
commit the landing wrote in its target that another lock pins, or something
abort could not read. The verdict is the same whichever workspace of the op
abort runs from.

**Why.** Abort puts each ref back at its starting state, keeping first every tip
and working copy it discards, in one slot per branch and per checkout. What
it cannot move, or a target branch something other than the landing moved
since, it refuses rather than move someone else's work under them.

Abort plans every step before it makes one, so the plan is blocked whole: a
landing's target is restored whole or not at all, and one obstacle on either side
refuses both. The refusal says `nothing is restored` (`nothing of either side is
restored` for a landing), keeps the op record and leaves `--continue` open. After
an abort has begun it says `nothing more is restored` and `--continue` is closed.

**Exits.** Make the fix the refusal names for each obstacle, then rerun `rwv
abort`. For a landing's target that something else moved, `rwv abort
--leave-target` ends the landing with its source restored and its target left
as it stands, and a landing stopped in its retire can instead finish with `rwv
land --continue`. Where a plan could not be read, `rwv abort
--leave-target` ends a landing without it. The refusal moves nothing and writes
nothing.

**Where this sits.** [Shared refs and drift](../explanation/joints/shared-refs-drift.md).

### `head-not-on-branch`

**Condition.** HEAD is detached, unborn, or unreadable in a repo the verb must
land on or move. `rwv land` checks both ends: every repo of the target, and
the project repo and every member repo of the source workweave.

**Why.** Landing work means advancing a branch. A detached HEAD names no
branch to advance, and an unborn one has no commit to advance from, so the
verb has nowhere to put the result.

**Exits.** Check out the branch you meant. For a detached repo in the source of
`rwv land`, the refusal prints the command, chosen by how HEAD stands
against the workweave's branch: `git switch <branch>` where the branch carries
HEAD; `git switch <branch>` then `git merge --ff-only <HEAD>` where HEAD is
ahead, since switching alone would leave HEAD's commits on no branch; and where
the two have diverged, `git switch -c <new-branch>`, then a rebase onto the
workweave's branch and a fast-forward of that branch to `<new-branch>`, which
leaves the workweave on its own branch rather than on a shared one. For an
unborn branch, make an initial commit first.

**Where this sits.** [Workweave lifecycle](../explanation/joints/workweave-lifecycle.md).

### `inapplicable-flag`

**Condition.** A flag was passed in a mode where it has no meaning.

**Why.** Accepting it silently would let an operator believe a constraint was
applied that nothing read. The refusal is generic: a per-flag
token would name the remedy's argument rather than a state.

**Exits.** Drop the flag, or switch to the mode that reads it — the message
names which. For example, `--force` on a verb that does not declare it refuses:
rwv has no blanket force, and each refusal names the flag that consents to the
one loss it would cause. A sub-verb, a flag or an operand that rwv once took
(`workweave log`, `init --adopt`, `fetch <source>`, `--strategy`) refuses the
same way, naming what replaced it.

### `init-inside-weave`

**Condition.** `rwv init <name>` ran in a directory that is inside a weave but is
not that weave's root, or inside a workweave.

**Why.** `rwv init` acts on the directory it runs in. A directory inside a weave
could mean "add a project to that weave" or "start a new weave here", and a
guess between them writes into the wrong tree. A workweave holds one project, so
a project is never added there.

**Exits.** To start a new weave, run `rwv init <name> --history <h>` from an
empty directory that is not inside a weave. To add the project to the existing
weave, run `rwv -C <weave-root> init <name> --history <h>`; the message prints
both lines for the weave it found, with the run's own `--history`. Nothing was
written.

**Where this sits.** [Weave root](../explanation/joints/weave-root.md).

### `interrupted-write-moved`

**Condition.** A write an operation began in a checkout was cut short, by a
kill or a failed step, and the checkout has moved since (the operator switched
or committed there), so the operation's `--continue` cannot finish it; or
`rwv abort` met such a write, restored every other checkout, and kept the
operation's record. The message names each checkout.

**Why.** Finishing the write would overwrite what was done there after the
kill, and putting it back would undo it. rwv does neither on its own.

**Exits.** `--abandon-interrupted`, on the operation's own `--continue` or on
`rwv abort`, ends the write where the checkout stands, keeps what the write
held as a restore point (`rwv restore-point list`), and goes on. `rwv abort` without it
restores everything else and leaves the record for a rerun.

### `invalid-ref-name`

**Condition.** A name is not usable as a ref-name component.

**Why.** rwv mints refs from names an operator supplies. A name git will not
accept as a ref becomes a failure deep inside a VCS call, far from the input
that caused it, so it is rejected at the boundary instead.

**Exits.** Choose another name. The rules are git's rather than rwv's, and the
message names which one was broken.

**Where this sits.** [Formats](./formats.md) lists the characters rwv's own
naming rules exclude on top of git's.

### `malformed-provider`

**Condition.** `--provider` is not `registry/owner`.

**Why.** The provider is two fields, and a single token could be either one.
Guessing would silently create a project under the wrong owner.

**Exits.** Spell it `registry/owner`.

### `malformed-repo-path`

**Condition.** A repo path is not `registry/owner/repo`.

**Why.** The three segments are what makes a path resolvable to a clone URL
without a lookup table. A shorter path names no registry, so no URL can be
inferred.

**Exits.** Supply all three segments, or pass a full URL and let `rwv member add`
derive the path.

**Where this sits.** [Formats](./formats.md).

### `malformed-workweave-address`

**Condition.** `-w` is not `<project>--<name>` with both halves non-empty.

**Why.** The flat address is the one spelling that identifies a workweave
without a path. Half an address cannot select one.

**Exits.** Give both halves, or address by path with `-C`.

### `marker-binding-disagreement`

**Condition.** The project this operation is bound to and the one the marker
records are not the same.

**Why.** A workweave is created for one project and holds that project's
repos. Acting under a different binding would write one project's state into
another's checkout.

**Exits.** Run the verb from the workspace whose marker matches, or pass the
project the marker records. Do not edit the marker to agree — that hides the
disagreement rather than resolving it.

### `missing-creation-param`

**Condition.** An `rwv member add --new` creation address's registry declares a
required parameter the supplied map has no entry for.

**Why.** rwv cannot mint a URL or an upstream from an incomplete
parameter set, and guessing a value would place or create something the
operator did not ask for.

**Exits.** Add `--param <name>=<value>` for each parameter the refusal names
— the same declared surface `rwv explain member`'s creation-parameter table
renders, so the two cannot disagree.

### `missing-vcs-tool`

**Condition.** A verb that reads or writes a repository could not start the
version-control tool its backend drives (`git`): no executable of that name is
on `PATH`, or the system refused to run it. The message carries what the system
said.

**Why.** Every repository operation goes through that tool, so a verb that
started anyway would stop at its first repository read, after it may already
have written something else. The check runs before the verb does anything.
`rwv explain`, `rwv completions`, `rwv setup claude`, `--help`, `--version` and
an external verb (a plugin, which rwv starts without reading a repository)
run without the tool.

**Exits.** Install git at the release the message names, or newer, and put it
on `PATH`.

**Where this sits.** [Install](../introduction.md#install).

### `nested-project-name`

**Condition.** The name would place a project inside another project.

**Why.** Projects are siblings under `projects/`. A nested one would be found
by the containment walk as part of its parent, and every path derived from it
would be ambiguous.

**Exits.** Choose a name that does not traverse into an existing project.

### `newer-workspace-state`

**Condition.** The project repo's workspace state, the file in its private
directory that records what the workspace last aligned its members for, names
a field or a value this rwv does not know: a newer rwv wrote it. Every verb
that reads it refuses, naming the field; `rwv status` reports the project's
alignment as unread and runs.

**Why.** What the newer rwv recorded there, such as a branch rename it began,
would be lost if this rwv read the file as absent and wrote it again. A file
that does not parse at all still reads as absent, and the next `rwv update` or
`rwv switch` writes it again.

**Exits.** Run the newer rwv, which reads the file: see [Upgrade to a new rwv
on an existing weave](../how-to/upgrade-rwv.md). This rwv writes nothing to it.

**Where this sits.** [Formats](formats.md#rwv-workspace-state--what-the-workspace-last-aligned-for).

### `no-active-project`

**Condition.** No project was supplied and none is selected here.

**Why.** Project-scoped verbs act on one project's repos. With no selection
rwv would have to pick, and picking wrongly acts on the wrong tree.

**Exits.** `rwv activate <name>` to select one, or pass `--project <name>` for
a single invocation.

**Where this sits.** [Weave root](../explanation/joints/weave-root.md).

### `no-clone-to-adopt`

**Condition.** `rwv member add --adopt <path>` names a path that holds no clone. A
bare repository is not a clone here: it has no checkout to register.

**Why.** `--adopt` registers a clone already on disk and reads its URL from
that clone. With nothing there, there is no URL to record and nothing to
register.

**Exits.** Name the clone by its path (relative to the directory `rwv` runs in), or drop `--adopt`
and give the URL to clone from (`file://` for a local remote, which is the
spelling for a bare repository on disk).

### `no-explain-entry`

**Condition.** `rwv explain` has no page for the words given: no verb, token or plugin by that name, or a second word that is not a sub-verb of the verb before it.

**Why.** `rwv explain` is reflection over core's committed, CI-checked
surfaces. It never consults `$PATH`, so a plugin's name is not an entry here
even when the plugin is installed and dispatchable.

**Exits.** The refusal lists the verbs and names `rwv explain <token>` for tokens (`project` is pointed at `rwv init`, `rwv clone --init-manifest` and `rwv integration`); when the second word is wrong it lists the verb's sub-verbs. `rwv explain` with no argument lists everything served. For a
plugin, its own `--help` is the documentation.

**Where this sits.** [Plugin boundary](../explanation/joints/plugin-boundary.md).

### `no-matching-registry`

**Condition.** `rwv member add` was given a URL from which no placement can be
derived, such as one with no owner and repo path (`https://example.com`).

**Why.** Every member lands at `<registry>/<owner>/<repo>/`, derived from its
URL: a built-in registry's name, the URL's own host, or `local` for `file://`.
A URL that yields no owner and repo cannot be placed on disk.

**Exits.** Give the repository's own clone URL. An argument that is not a URL
at all is a different refusal, `unresolvable-repo-source`.

### `no-op-recorded`

**Condition.** `--continue` or `abort` was invoked where no operation is
recorded.

**Why.** Both act on the op record. With none present there is nothing to resume or
roll back, and inventing a starting point would replay from a state no
operation ever established.

**Exits.** Omit `--continue` to start a new operation. If you expected one to
be in flight, it completed or was already aborted.

### `no-remote-default-branch`

**Condition.** A repo records no default branch for its remote (`origin/HEAD`
is unset, for git). `rwv member add` reads it to fill `branch`, and `rwv push` reads
it for the project repo, whose canonical branch it is.

**Why.** rwv records what to track and what to publish rather than guessing
`main`. A repo with no recorded default gives nothing verifiable to use, and a
fabricated guess would be wrong silently.

**Exits.** The message names the repair for the VCS in question — for git,
`git fetch origin && git remote set-head origin -a` in the named repo — then
re-run. `rwv member add <url>` names its own, in the clone it keeps: a fresh clone
records any default the remote names, so the remote has either no branch yet
or a default that names none of its branches. For the first, commit in the
clone and publish the branch; for the second, switch to one of the branches the
message lists. Either way, record the branch as the remote's default (for git,
`git remote set-head origin <branch>`). `rwv member add --adopt` reads the same two
cases from what the clone has taken in; where it has taken in no branch, the
message leads with taking the remote in (for git, `git fetch origin`), then
names recording the default the remote names (`set-head -a`) if the remote has
a branch and the first publish if it has none.

### `no-remote-url`

**Condition.** `rwv member add --adopt` names a clone with no remote to read a
URL from, one with several remotes (the URL to record is a choice among them),
or one whose remote records a relative path.

**Why.** The manifest records where a repo comes from. A clone with no remote
has no origin to record, and an invented one would not fetch. A clone with
several remotes would have rwv pick one for you: name the URL instead
(`rwv member add <url>`, for a clone at that URL's placement), or remove the
remotes that are not the member's. git reads a relative path from each
checkout's own directory, so it names no one remote to record.

**Exits.** Add the remote to the clone, or give it an absolute URL
(`git -C <path> remote set-url origin <url>`), and re-run; or move the clone
aside and add the repo by its URL.

### `no-such-workweave`

**Condition.** The address names no recorded workweave.

**Why.** Addressing is by record, not by directory scan: a directory that
looks like a workweave but is not recorded in the project clone's workweave index is not addressable.

**Exits.** `rwv workweave list` shows what is recorded. If the
directory exists but is unrecorded, `rwv doctor --fix` adopts it when it sits
in the recorded container under the expected name. A target for `rwv land`
that is a bare word names a workweave; to name a directory, write `./<dir>`.

**Where this sits.** [Workweave hierarchy](../explanation/joints/workweave-hierarchy.md).

### `no-weave-root`

**Condition.** The containment walk found no weave above the working
directory.

**Why.** Every path rwv resolves is relative to a weave root. Without one
there is no frame to interpret the command in.

**Exits.** `cd` into a weave, or `rwv init` to create one here.

**Where this sits.** [Weave root](../explanation/joints/weave-root.md).

### `non-clone-at-placement`

**Condition.** `rwv member add <url>` finds something at the member's placement that
is not a clone: a directory, empty or not, or a file. From a workweave the
workweave's own placement is checked too, and so is it for `rwv member add --adopt
<path>` when `<path>` lands inside the workweave.

**Why.** A clone at the placement can stand in for the one `add` would make,
because its `origin` can be compared with the URL. Anything else has no remote
to compare, cannot be registered, and leaves no room to clone or place a
checkout.

**Exits.** Move it aside and re-run the command the message names. Nothing
was written.

### `not-a-project`

**Condition.** `rwv clone <source>` cloned a repository that holds no `rwv.toml`,
or holds no commit at all.

**Why.** A project is a repository that carries its `rwv.toml`. `clone` does not
guess that a repository is meant to become one, so it refuses, removes the clone
it made, and leaves nothing on disk.

**Exits.** To make the repository a project, run the line the refusal prints,
`rwv clone <source> --init-manifest --history <linear|merge|ff-only>`: it writes the skeleton `rwv.toml`, recording that `history`, and the
lock merge driver's attribute line, commits those and nothing else (the
repository's first commit when it was empty), then clones as usual.

### `occupied-bootstrap-dir`

**Condition.** The bootstrap target is neither a workspace nor empty, and no
consent flag was given.

**Why.** Bootstrapping writes weave structure into a directory. Doing that
over unrelated content mixes two trees with no record of which files were
whose.

**Exits.** Choose an empty directory, or pass `--allow-non-empty-dir` to
accept bootstrapping over what is there.

### `occupied-placement`

**Condition.** An `rwv member add <url>`, or an `rwv member add --new` creation address,
places at a path the manifest already maps to a different URL.

**Why.** Placement is a function of the identity a registry mints, not of a
creation parameter like `--param root=<dir>`. Two different roots naming the
same owner and repo would both place at the same path if this proceeded
silently, and the second creation would overwrite the first's meaning in the
manifest without saying so.

**Exits.** To finish an entry already in the manifest, re-run with the URL it
records. Otherwise use a different owner or repo so the two do not collide, or,
if replacing it is what's intended, remove the existing entry and its clone
first with `rwv member remove <path> --delete`. A plain `rwv member remove` keeps the clone,
which the re-run then refuses as `foreign-clone-at-placement`. In a workweave,
whose clones the primary weave holds, run the delete in the workweave and then
in the primary weave.

### `op-acquisition-raced`

**Condition.** The atomic create of the op record lost to a peer whose record then
vanished.

**Why.** Two processes tried to start an operation at once. One won and then
finished or aborted, so by the time this process looked, the record it lost to
was gone — a race, not a stuck state.

**Exits.** Retry. This is distinct from `op-in-progress`, where a record is
present and the exits are resume-or-abort rather than retry.

### `op-in-progress`

**Condition.** An operation (`rwv sync`, `rwv land`, `rwv cherry-pick`,
`rwv member move`, `rwv adopt`, or `rwv pull` or `rwv update --remote` that merges
or resets) is recorded in this workspace or leases it, and the verb is not one
that runs during it. Those
are the verbs that only read (`rwv status`, `rwv log`, `rwv doctor`, `rwv
restore-point list`, `rwv branch list`, `rwv workweave list`), `rwv doctor --fix`,
whose repairs leave the operation's starting states and record as they stand, the
operation's own `--continue`, and `rwv abort`; those two refuse while a process
still runs the operation. Every other verb refuses before it reads or writes
anything.

**Why.** An operation in flight is rewriting the very repos another verb would
read or move, and saved where each of them stood. The op record persists across a crash — there is no
auto-expiry. Its `--continue` or `rwv abort` beside the process still running it
would drive or undo what that process is doing, and it would go on.

**Exits.** Two, and the message names both: resume with `--continue` from the
owning workspace once the cause is resolved, or `rwv abort`, which rolls the
whole operation back or, where it cannot, refuses before anything moves, naming
what is in the way and the command that ends the operation. Where a process still
runs the operation, the message says so instead, and the exit is to let it end.

**Where this sits.** [Stops and abort](../explanation/joints/stops-and-abort.md).

### `op-parked`

**Condition.** A phase stopped and the op record is held at that phase.

**Why.** The refusal that stopped the phase changed nothing, and the operation
is still recorded. Both ways out of it remain open, which is what a fresh
refusal cannot tell you.

**Exits.** Fix the cause the message names, then `--continue`; or `rwv abort`
to roll the whole operation back. The route line for a parked operation names
the refusal that stopped the phase where that refusal has its own token, so you may be sent to
a more specific entry than this one.

**Where this sits.** [Stops and abort](../explanation/joints/stops-and-abort.md).

### `operation-on-other-engine`

**Condition.** `--continue` or `rwv abort` was run on an operation that was
started on an engine this build of rwv does not have. The engine is what
carries out rwv's work on repositories: `git`, or `jj` in a build that has it.
The message names the engine.

**Why.** Each engine writes down in its own way what it began and did not
finish. A build that cannot read that would take a half-done step for a done
one, or put back less than the operation moved.

**Exits.** Run the same command with a build of rwv that has the engine the
message names. The operation's record is whole, so nothing is lost by waiting,
and discarding the record is not an exit: it is what the abort rolls back from.
Verbs that only read run meanwhile.

**Where this sits.** [Stops and abort](../explanation/joints/stops-and-abort.md).

### `partial-run-aborted`

**Condition.** Some repos failed, and an artifact that would otherwise be
written was withheld.

**Why.** This is not a bare failure tally. A lock or success record written
over a partial run would describe a state that never existed, so the run
declines to write it — the withholding is the decision this token names.

**Exits.** Fix the failures the run listed, then re-run. Nothing partial was
recorded, so the re-run starts from the same place this one did.

### `project-dir-missing`

**Condition.** The named project has no `projects/<name>/` in this workspace,
or that directory is not a repository of its own, so there is no clone to keep
the project's workweave index in.

**Why.** A project is its directory. rwv will not create one implicitly to
satisfy an address, because a typo would then produce an empty project rather
than an error.

**Exits.** `rwv activate` lists the projects that exist, each as the command that
activates it. Check the spelling against `rwv status`, or `rwv clone` the project
into this workspace if it belongs here. Where the directory is there and is not
a repository, make it one with its files committed, as the refusal prints, and
re-run.

### `project-dir-occupied`

**Condition.** The project directory name is already taken.

**Why.** Two projects at one directory name would share every derived path.
rwv will not merge into an occupied slot, because the occupant's files are not
rwv's to reinterpret.

**Exits.** For `rwv clone <source>`: if the project already there is the one
you meant, `rwv update --project <name>` brings up its members in place; to
clone the other one too, run `rwv clone <source>` in an empty directory, which
becomes a weave of its own. For `rwv init`, choose another name.

### `provider-cannot-mint-url`

**Condition.** `rwv init --provider <registry>/<owner>` names a registry that
cannot construct a clone URL from an owner and a project name alone.

**Why.** `init --provider` mints a URL and adds it as the project repo's
remote; it carries no creation surface of its own — no `--root`, no
parameters — so a registry whose clone URL needs more than that, `local`
being the case that exists, has nothing to mint from.

**Exits.** Create the project without `--provider` (`rwv init <name> --history <h>`), then
set the remote once the repository exists elsewhere.

### `registry-path-disagreement`

**Condition.** Two paths both claim to be this workweave.

**Why.** The index maps a name to one path. Two claimants mean a delete could
remove either, and the one it removes is not the one the operator addressed.

**Exits.** Where two markers claim the name, the refusal prints the
`rwv workweave create <other-name> --project <project> --dir <claimant>` that
names the other claimant; run it, then re-run. Where the caller reached the
workweave through another path, inspect both directories and retire the stale
one, then re-run.

### `repair-target-changed`

**Condition.** The object `--fix` re-observed before acting is gone or moved.

**Why.** `--fix` observes, decides, then re-observes immediately before
writing. A target that changed in that window is one another process is
touching, and repairing it would act on a state nobody surveyed.

**Exits.** Re-run `rwv doctor --fix`. This is a race rather than a fault:
whether it vanished or merely moved is timing, which is why one token covers
both.

### `replay-unrecorded`

**Condition.** An operation that rebased a branch needs to know which commit
each replayed commit became, to move the pins of a project branch or carry a
dependent along, and no record the rebase kept describes the branch's tip: the
rebase was not started by rwv, or the branch was rewritten afterwards, by an
amend or a reset, in a way the rebase's record does not cover.

**Why.** Which commit became which is what the rebase itself recorded. Matching
commits by author, date or subject would guess, and a wrong guess pins a
commit the branch never held or moves a pin onto the wrong one, without a word.

**Exits.** The refusal prints the ones that work. Where the branch is a
rebase's result, as `rwv land` and `rwv sync` rebase a member or the project,
`--continue --take-as-finished` takes the branch as it stands as the
integration's result: the relock pins it, no pin elsewhere is moved by a guess
at which commit became which, the operation records the tip it took for that
repo, and the rebased restore point of the tip the rebase left is kept after the
operation ends. A carry's result is not taken this way. `rwv abort` puts back
what the operation moved, keeping first, in the branch's slot, any tip it resets
that holds a commit nothing else reaches, such as an amended one. Then rerun the
verb. Nothing was moved by this refusal.

### `repo-not-in-manifest`

**Condition.** `rwv member remove` names a path the manifest does not carry, and
this workspace holds no checkout there that is this project's to finish
removing: one this project's lock still names, or one no other project lists.

**Why.** Removing something absent is either a typo or a stale script. Silently
succeeding would let both go unnoticed. A checkout another project lists is
that project's, not this one's leftover.

**Exits.** Check the spelling against `rwv status`. An entry removed from
`rwv.toml` by hand is finished by `rwv member remove <path>` while its checkout is
still on disk; this refusal means there is no such checkout here.

### `repo-already-in-project`

**Condition.** `rwv member move` names a repo the destination project already
lists.

**Why.** Moving is copying the entry as it stands. A destination that lists the
repo has an entry of its own, which the move would replace or duplicate, and
neither is a move.

**Exits.** Drop the repo from the source alone with `rwv member remove <repo>`,
or leave it in both projects. Nothing was written by this refusal.

### `repo-without-commits`

**Condition.** A repo the create would fork has no resolvable HEAD.

**Why.** A workweave forks each repo at a commit. A repo with no commits has
no point to fork from, and creating an empty checkout would produce a
workweave whose repos are not comparable to the source's.

**Exits.** Make an initial commit in the named repo, or remove it from the
manifest if it does not belong.

### `reserved-repo-path`

**Condition.** A repo path is `(project)`.

**Why.** `(project)` is how the project repo is named wherever a repo is a key:
in an operation's recorded tips, in `--json` records, and in the output of
`rwv abort`. A member at that path could not be told from the project repo.

**Exits.** Choose another path for the member. This is a validation refusal —
nothing was written, so there is nothing to undo.

**Where this sits.** [Formats](./formats.md) states the path grammar.

### `resume-contradicts-record`

**Condition.** `--continue` arguments disagree with the recorded operation, or
an abort of it has begun and is not finished.

**Why.** The record is what the operation is; the arguments are what the caller
believes it is. Proceeding under the caller's belief would resume a different
operation than the one that stopped.

**Exits.** Re-invoke `--continue` with arguments matching the record — the
message names both sides — or `rwv abort` if the record is the thing that is
wrong. An abort that has begun is finished by `rwv abort`.

### `revision-not-found`

**Condition.** A revision as it was spelled — on the command line, or in a
manifest or a lock — names no commit in the repository, or a commit rwv reads
a file from holds no such file. The message names the spelling, or the commit
and the file.

**Why.** rwv acts on a commit only when a spelling names one; it does not
guess another. Most often the lock pins a revision the local clone has never
fetched, or one rewritten upstream after the lock was written.

**Exits.** `rwv update` fetches before it refuses, so a pin it cannot find is
gone from the remote rather than absent from the clone: it was rewritten
upstream or never pushed. The refusal prints the line that pins a revision the
remote holds, `rwv member pin <repo> <rev> --commit`, and the next `rwv update`
succeeds. Fetching again does not help there, and `rwv lock --repo <repo>`
refuses to move the pin backwards onto the working tip. A revision named to
`rwv member pin` that the clone has never fetched is refused with `rwv fetch` as
its printed exit. A commit that holds no file is not a state of the
project: pin a commit that does.

**Where this sits.** [Lock as derived](../explanation/joints/lock-as-derived.md)
covers why the lock is recorded afresh rather than repaired.

### `rival-integrations-enabled`

**Condition.** `rwv integration set-enabled <name> true` named an integration
while one of its rivals is enabled, or a verb that runs the install hooks found
two rivals both enabled in `rwv.toml`. `npm-workspaces` and `pnpm-workspaces`
are rivals: both drive the members that carry a `package.json`.

**Why.** Rivals install the same members with different tools, each writing
its own lock and its own `node_modules`. Run together, one tool's install
fails on what the other wrote; `npm install`, for one, rejects the
`workspace:*` dependencies pnpm reads.

**Exits.** Swap one for the other in one commit. The message names the
command, for example `rwv integration swap npm-workspaces pnpm-workspaces`.
After a hand edit of `rwv.toml` that enabled both, `rwv doctor` names the pair
as `config-rejected`, and turning either one off with the verb clears it.

### `starting-state-unfiled`

**Condition.** An operation that moves repos (`rwv land`, `rwv sync`, `rwv pull`,
`rwv update --remote`, `rwv cherry-pick`, `rwv member move`) could not write the
starting state it keeps of a repo before moving it, so it did not start, or a resumed
port did not go on. The message names the repo and what the VCS said.

**Why.** `rwv abort` puts a repo back only from its starting state. An operation
that moved a repo it holds none of could not be undone, so it moves nothing
until every starting state is written.

**Exits.** Clear what kept the VCS from writing the starting state (the message says;
a ref named like the starting state namespace, a full disk, a store that cannot be
written), then rerun the verb. The starting states already written were dropped and
nothing moved. A resumed port keeps its record and what it moved: the message prints
its `rwv cherry-pick --continue`, which goes on once the cause is cleared, and the
`rwv abort` that rolls it back.

### `selector-matched-nothing`

**Condition.** `--role` or `--repo` was well-formed but names no repo of the
project. `--repo projects/<name>` names the project repo.

**Why.** A selector that matches nothing is a misspelling or a pattern that can
never match, such as a regex anchored at `^` against a path that does not begin
with it. A verb that reported success for it would publish, fetch or update
nothing and say it was done.

**Exits.** Correct the selector against the paths `rwv status` lists, or drop
`--role` and `--repo` to act on every repo.

### `shared-clone-referenced`

**Condition.** `--delete`'s clone is referenced by other projects, and
`--delete-shared-clone` was not given. Or a link makes the clone another's too:
it stands in another weave, or it is also the clone at another path that a
project of this weave lists. Or the `rwv.toml` of a project of this weave does
not read, or a link under `projects/` leads nowhere, as on a disk that is not
mounted, so that nothing says whether the project lists the clone. In a
workweave, a link stands anywhere on the way to the checkout. Or `rwv leave`
names a repository that a link leads to in another workspace. Nothing is changed.

**Why.** One clone can serve several projects. Deleting it because one project
dropped the repo would break the others without their asking. What stands behind
a link into another weave is that weave's.

**Exits.** Drop the repo from the manifest without `--delete` to leave the
clone in place. Where other projects reference it, `--delete-shared-clone`
accepts removing it for every one of them; it accepts nothing where a link
stands, or where a project does not read: mend its `rwv.toml`, mount its disk, or
take away a link that leads nowhere for good. A clone on another disk that only
this weave uses goes as asked, and where the member's own path is a link at the
primary, only that link goes, unless another above it leads into another weave.
To leave a repository of another workspace, run `rwv leave` there; `rwv leave
--all` here goes past it.

### `shared-name-contested`

**Condition.** Two projects claim one weave-root surfacing name.

**Why.** Surfacing links live at the weave root, which is a single namespace.
Two claimants mean whichever activates last wins, and the loser's link
silently points at the other's file.

**Exits.** Rename the surfaced file in one of the projects, or stop surfacing
it there.

**Where this sits.** [Symlinks as structure](../explanation/joints/symlinks-as-structure.md).

### `state-claim-held`

**Condition.** A peer process holds the state-file claim past the wait budget.

**Why.** State files are written under a claim so two processes cannot
interleave writes. The budget exists so a hung peer surfaces as a refusal
rather than an indefinite hang.

**Exits.** Wait for the other process and re-run. A claim whose process has
ended is taken over by the next run, so a killed rwv never needs its claim
cleared by hand. Where the filesystem has no file locks, a claim held by a
process on another host cannot be checked from here: the refusal names the
holder, and rerunning from that host takes the claim over once it is gone; if
that host is gone, `rwv doctor --fix --release-unreachable-claims <path>` releases it, the refusal naming the path. A
landing's claim on its target is the exception: it is held by an operation,
not a process, for as long as the operation stands, and the refusal names
that operation's workspace and the command that continues it. The holder is
a landing into the same branch, or a `sync` or landing that carries the
branch along as a dependent of the branch it rewrites. End it there with the
printed continue (`rwv land --continue` or `rwv sync --continue`) or `rwv
abort`; never delete its claim. While such a claim stands, `rwv switch`,
`rwv branch delete|rename|set-mode`, `rwv member set-branch`, `rwv workweave
delete`, `rwv push` and `rwv update --remote` refuse to move, delete, rename,
re-point or publish the branch it is held on or a branch its operation lands
into or carries, with the same two exits. A landing claim whose workspace is here and
no longer records its operation, and whose lock no process holds, is taken over by
the next landing; one whose
workspace is not here to read is refused, by a landing and by each verb
above, as
[`claim-owner-unreachable`](doctor-findings.md#claim-owner-unreachable), and
one that holds what this rwv does not read as
[`claim-unreadable`](doctor-findings.md#claim-unreadable), and one it cannot
read at all as [`claim-unopenable`](doctor-findings.md#claim-unopenable). A
claim whose `format` marker names a format this rwv does not write is one it
does not read, refused as `claim-unreadable`.

### `surfacing-path-occupied`

**Condition.** Something rwv did not create sits where a surfacing link
belongs. A real file at a lock file's path (`Cargo.lock`, `package-lock.json`,
`pnpm-lock.yaml`, `uv.lock`, `go.work.sum`) is not one: it is the tool's own
write that missed its link, and is taken into the project rather than refused.

**Why.** rwv replaces links it authored, never files it did not. An occupant
with no provenance may be an operator's real file, and overwriting it would be
silent data loss. Every wanted path is read before any link moves, so the
refusal names every occupant at once and leaves the root presenting what it
presented before.

**Exits.** Move or delete the occupant yourself, then re-run the verb that
surfaces it.

**Where this sits.** [Symlinks as structure](../explanation/joints/symlinks-as-structure.md).

### `target-dir-occupied`

**Condition.** The directory slot is taken by an occupant rwv cannot address.

**Why.** Distinct from the `name` kind's `taken`: that occupant is a workweave
rwv could name and retire, this one is not addressable, so there is no verb
that can clear it.

**Exits.** Look at what the directory holds first: a create that was cut short
may have left it, and files of yours may stand there since. Then clear it
yourself, or choose another with `--dir`. Where the directory came from the
workweave's name, another name chooses another directory too.

### `undo-ambiguous`

**Condition.** `rwv undo` was run without an entry, and the newest verb that finished
ran in a workspace that is gone, as after `rwv land --retire`. In a workweave this
counts only a verb that changed a branch checked out there.

**Why.** A plain `rwv undo` takes back the newest verb of the workspace it is run in.
Whoever goes on here after a landing that removed its workweave may mean the landing,
and the newest verb run here is an older one.

**Exits.** Nothing was changed. The message names both verbs and prints the `rwv undo
<id>` for each. Run the one you mean.

### `undo-blocked`

**Condition.** Something the entry changed cannot go back to how it was, or
putting it back would take away something newer.

**Why.** An undo that did part of the work would leave repos that do not belong
together. So all of it is judged first, and one thing in the way keeps every repo
as it is.

**Exits.** The message has one line for each thing in the way, with what clears
it. Clear each and run the same `rwv undo` again; `--dry-run` tells whether
anything is left.

| In the way | What to do |
|---|---|
| commits made since on top of what the entry left, each named, or a branch, a checkout, a branch record or a file changed since | undo what changed it first: `rwv undo --list` names each verb that has an entry. A checkout on another branch can also be put back on its own. A commit of your own in a landing's target is moved to a branch of its own first |
| the undo would write over an edit, or remove a checkout that holds one | commit it or move it away |
| a remote has a commit the undo takes out | take it out with a new commit instead, and push that (git: `git revert`) |
| a checkout is on a branch the undo deletes | switch it to another branch |
| an operation is stopped in a checkout | finish it or abort it |
| a commit or a clone is gone | the entry cannot be undone |

For a landing that a remote has, or that has commits on top, the message also
lists the landing's own commits in each repo, without merges and without those it
took in from the target's upstream. To take them out by hand, make the workweave it prints, run
`git revert` on them there, and land it. Where `git revert` stops on `rwv.lock`,
because a later commit moved the same pin, keep the target's `rwv.lock`: the
landing writes the pins anew.

### `undo-failed`

**Condition.** An undo began to write and one of its steps failed: git held a
lock, or a file could not be written.

**Why.** An undo is whole or not there, so what it had written was taken back.
Every repo is as it was before the undo, and the log has both the undo and the
entry that took it back.

**Exits.** The message names what failed. Clear that, then run the same `rwv undo`
again.

### `undo-of-an-abort`

**Condition.** The entry given to `rwv undo` is an abort.

**Why.** An abort ends a verb that was not finished. The entry holds what the
abort changed in the repos, but not how far the verb had come, so nothing could
`--continue` from what an undo would bring back.

**Exits.** Run the verb again, as the message spells it. It stops again where it
stopped before. If you had begun to resolve that stop, the `rwv restore-point
restore` line in the message then brings your files back as they were. Where the
restore point was dropped, the message names the commit the entry holds, for as
long as the log keeps the entry.

### `unrecognized-root-entries`

**Condition.** A workweave being removed, by `rwv workweave delete` or by
`rwv land --retire`, holds at its root entries nothing declares disposable, or
a full clone that `rwv doctor --fix` moved aside to `.<repo>.rwv-replaced`, and
`--discard-unrecognized` does not consent to losing them.

**Why.** A seat's root is where briefs, reports and logs end up, content held
nowhere else, and removing the directory would lose them with no way back.
Only a declaration makes an entry disposable: rwv's own files, the paths an
enabled integration generates at the root, the `[workweave]` `link` entries,
`copy` entries still byte-identical to their source, and the `disposable`
list. Age, size and name decide nothing.

**Exits.** Move what you want to keep and run the verb again; for a clone moved
aside, the refusal prints the `rm -rf` that removes it;
`--discard-unrecognized` (`rwv land --continue --discard-unrecognized` after a
retire stopped here) removes the listed entries with no backup, and the line
printed for it repeats the other `--discard-*` flags the run was given;
`rwv workweave set-disposable <path>...` declares paths that go without
asking. A refused `rwv land --retire` has landed: the
workweave stays.

### `unremovable-entries`

**Condition.** A workweave being removed, by `rwv workweave delete` or by
`rwv land --retire`, holds a directory another user owns that denies this one
the read, write or search access emptying it needs: a cache a container
wrote as root, say. A checkout being removed by itself, by `rwv member remove
--delete` or a prune, refuses the same over one that it cannot list.

**Why.** Removal is checked before anything is taken apart. A removal that
stopped partway would leave a directory with its checkouts and marker gone and
the rest still there, which no verb addresses. A read-only directory this user
owns is not refused: rwv grants itself the access and removes it, since the
tree is going anyway.

**Exits.** Remove the named directories, or give them to this user, then run
the command the refusal names: `rwv workweave delete <name>` or `rwv member
remove <repo> --delete` again, or `rwv land --continue` to finish a landing's retire. Or `rwv abort` the
landing, which keeps the workweave.

### `unaccepted-generated-content`

**Condition.** Attested generated files hold content rwv never accepted, and no
consent was given.

**Why.** rwv records a digest when it accepts a generation. Content that does
not match was written by something else, and regenerating over it would
discard an edit nobody recorded.

**Exits.** Inspect the difference. Keep the edit by moving it somewhere rwv
does not own, or accept the regeneration with the consent flag the message
names.

**Where this sits.** [File ownership](../explanation/joints/file-ownership.md).

### `uncompilable-selector`

**Condition.** A `--repo` pattern does not compile.

**Why.** An uncompilable pattern selects nothing, and a repo subset that
silently selects nothing looks like a successful no-op run.

**Exits.** Fix the pattern. The engine's own error is quoted in the message;
that text belongs to the pattern library rather than to rwv.

### `unknown-finding-kind`

**Condition.** `--kind` names nothing in the doctor wire vocabulary.

**Why.** Filtering on an unknown kind would report zero findings, which is
indistinguishable from a clean weave — the most dangerous silent success in the
tool.

**Exits.** The refusal lists the valid kinds, derived from the vocabulary
itself: the kinds `violations` carries and the integration kinds `issues`
carries. [Doctor findings](./doctor-findings.md) has an entry for each.

### `unknown-integration-setting`

**Condition.** `rwv integration set-enabled` or `rwv integration set` named an
integration no built-in integration has, a key the named integration does not
read, or a value that is not a TOML value.

**Why.** The setters write `rwv.toml`, which refuses an unknown integration or
key when it is read, so a name or key the manifest would refuse is refused
before anything is written.

**Exits.** The refusal lists the accepted integration names or the accepted
keys. Quote a string value (`'"sccache"'`) and bracket a list
(`'["turbo.json"]'`).

### `unknown-registry`

**Condition.** `--provider` names a registry rwv does not have.

**Why.** The registry is what turns a path into a clone URL. An unknown one
cannot do that, and defaulting would fetch from somewhere the operator did not
name.

**Exits.** Use one of the built-in registries, or give a full URL so no
registry lookup is needed.

### `unknown-role`

**Condition.** A role value names no known role, including the legacy
spellings.

**Why.** Roles decide what sync and push will do to a repo. An unrecognized
role has no defined behavior, and defaulting one would apply a policy the
manifest did not ask for.

**Exits.** Use one of the values in [Roles](./roles.md). Legacy spellings are
recognized well enough to be rejected by name rather than silently accepted.

### `unknown-verb`

**Condition.** The name is neither a core verb nor an `rwv-<verb>` executable
on `$PATH`.

**Why.** rwv dispatches unknown verbs to plugins by convention. A name that
matches neither is a typo or a missing install, and guessing between them
would run the wrong thing.

**Exits.** `rwv --help` lists core verbs. `project` is not a verb group: the
refusal names `rwv init`, `rwv clone --init-manifest` and `rwv integration`,
which create and configure a project. A verb rwv once had, such as `role`,
`sync-to` or `run`, is refused naming what replaced it, and the old spelling never
runs. For a plugin, check it is installed
and named `rwv-<verb>`. `rwv each` is a plugin that every release channel
installs beside `rwv`; refused here, its `rwv-each` is not on `PATH` — see
[rwv each](./rwv-each.md#installation). This is distinct from `no-explain-entry`, which
refuses names that *do* dispatch.

**Where this sits.** [Plugin boundary](../explanation/joints/plugin-boundary.md).

### `unfinished-verb`

**Condition.** An entry of the operation log is not finished: its verb stopped,
runs right now, or was killed. Either `rwv undo` was given that entry, or a verb
that records its changes was started in a workspace the entry covers.

**Why.** An unfinished entry is the only record of what its verb has moved so
far. A second entry beside it would be taken back against repos the first left
half changed, and there is no finished work in it to undo.

**Exits.** The message names the verb and the entry.

- The verb stopped: finish it with its own `--continue`, or take it back with
  `rwv abort`, in the workspace the message names.
- It runs: wait for it, then run the command again.
- It was killed: the next verb that writes settles it, and an undo cut short is
  finished then. Where something in the way keeps it from being settled, the
  message says what. Clear that and run the command again.

### `unreadable-log-entry`

**Condition.** A file in `.rwv/log/` of the primary cannot be read as an entry.
Another release of rwv wrote it in a form this one does not know or with a kind
of change it does not know, or the file is damaged.

**Why.** What an entry says decides what `rwv undo` and `rwv abort` move, so
nothing is moved on a guess. An entry that had ended is in nobody's way. One that
had not blocks the workspaces it names. Where its verb was killed, or its first lines
cannot be read either, it blocks every verb that writes in the weave: nothing
else would settle it.

**Exits.** The message names the file, and the release that wrote it where the
file says so. Run that release to finish, abort or undo the entry. An entry that
had ended can also be left: it goes after 30 days.

Where that release is gone, the message prints
`rwv -C <workspace> abort --discard-unreadable-record`. It drops the entry and
moves nothing back. A commit that only the entry held is kept as a restore point,
which it names. If the operation still has a record, end that next, with
`rwv abort` or `--continue`.

### `unreadable-op-lease`

**Condition.** A workspace holds an `.rwv-op-lease` this rwv cannot read, so
which operation holds the workspace, and where its record is, cannot be told.
Every verb that reads op-state there refuses; `rwv status` reports it instead.

**Why.** A lease is what keeps a second operation out of a workspace an
operation is moving. One that names no operation cannot be followed to a record
to resume or abort, and nothing can tell whether its operation still runs.

**Exits.** The message prints `rwv -C <workspace> abort --discard-unreadable-record`,
which removes that lease and nothing else. An operation that still runs loses
its hold on the workspace; a readable lease is never removed this way. The
operation the lease belonged to, if its record still stands elsewhere, keeps
its own exits there.

A lease another rwv release wrote, in a schema or with a key this release does
not know, refuses with the same removal line and names that release. Its own
exit is that release, which ends the operation, or the upgrade to it if it is
newer than this one.

### `unreadable-status`

**Condition.** A dirty-state read failed, so the operation failed closed.

**Why.** The gate asks whether a checkout is clean. When that cannot be
answered, treating it as clean would rebase over unknown state — so an
unreadable repo is refused rather than assumed.

**Exits.** Inspect the named repos directly (`git -C <repo> status`) and fix
what makes them unreadable, then re-run. No commit-or-stash advice is offered
here on purpose: rwv cannot enumerate changes it could not read.

### `unrenderable-name`

**Condition.** A name spells a character the flat rendering reserves.

**Why.** Project and workweave names are rendered into a single flat address.
The excluded characters are the ones that would make two distinct pairs render
the same string, so the address would stop identifying one checkout.

**Exits.** Choose another name. [Formats](./formats.md) lists the excluded
characters and the rule each one protects. `rwv workweave create` and
`rwv workweave delete` take a workweave as its bare name or as the `-w`
address `<project>--<name>` of the project they resolve to; the address of
another project is refused here, because `--` is excluded from a name.

### `unresolvable-repo-source`

**Condition.** The source parses as neither a URL nor a registry shorthand
(`<registry>/<owner>/<repo>`, its first segment a built-in registry). For
`rwv member add` and `rwv clone` this includes a plain path, relative
or absolute, and a two-segment `<owner>/<repo>`, which names no registry; so does a
member's `url` in `rwv.toml` when `rwv clone`, `rwv update` or `rwv sync` clones
it. For a member, `rwv clone` and `rwv update` name this token after that member's error line
and in its `--json` record's `refusal`, and the run as a whole ends with
`partial-run-aborted`. `rwv doctor` reports every such member as
`provenance` / `unresolvable-url` before any clone is attempted.

**Why.** A plain path could name a remote to clone from or, for `rwv member add`, a
clone already on disk to register, and `<owner>/<repo>` could name a repo on any
registry or a relative path. Guessing between them clones from somewhere
unintended or records the wrong URL, so each meaning has its own spelling.

**Exits.** The message names them. To clone from a local remote, spell it as a
URL: `file:///abs/path`, in `rwv.toml` as well. To register the clone already at that path under the
weave root: `rwv member add --adopt <path>`. To bring up the members of a project already
in this weave, drop the source: `rwv update --project <name>`. Otherwise give a
full URL, or the shorthand with its registry (`github/<owner>/<repo>`; the message
lists the registries). A member `url` holding neither is corrected with
`rwv member set-url <repo> <url>`.

### `unspellable-directory-name`

**Condition.** `rwv member add --adopt <path>` names a clone whose position under the
weave root passes through a directory name no member path can spell: one
holding a `\`, which on Unix is an ordinary filename character, or one that is
not valid Unicode. The refusal names the directory and which of the two it is.

**Why.** The member path `--adopt` records is the clone's position under the
weave root, written with `/` between names. A `\` read as a separator would
record a different directory, and a member path is text, so a name that is not
Unicode has no spelling in it. rwv does not rename the directory itself: any
new name would be a guess.

**Exits.** Rename the directory to a name without `\` that is valid Unicode,
then run `rwv member add --adopt` with the clone's new path. Nothing was written, so
there is nothing to undo.

**Where this sits.** [Formats](./formats.md) states the path grammar.

### `unsupported-vcs-tool`

**Condition.** The version-control tool a backend drives (`git`) is older than
the oldest release that backend runs on, or names no release when asked its
version. The message names the release found and the release required.

**Why.** rwv runs commands and options that older releases lack. Started on
one, a verb would fail partway through, with the tool's own error about an
unknown option, after it had already changed some repositories and not others.
The check runs once, before the verb reads or writes anything. Commands newer
than the required release are detected rather than required: rwv uses another
way to do the same work where the installed tool lacks them. `rwv explain`,
`rwv completions`, `rwv setup claude`, `--help`, `--version` and an external
verb (a plugin) run with any release.

**Exits.** Install the required release or newer and put it first on `PATH`;
`git --version` shows which one `PATH` finds.

**Where this sits.** [Install](../introduction.md#install).

### `untracked-collision`

**Condition.** Untracked files stand where the operation must write.

**Why.** Untracked files are normally harmless — they survive rebase and
fast-forward untouched, which is why dirt checks ignore them. This is the
exception: these specific paths are ones the operation would overwrite, and
they are not in any commit to recover from.

**Exits.** Move or delete the named files, then re-run.

### `unusable-creation-param`

**Condition.** An `rwv member add --new` creation parameter's value cannot be used
as given: a name the registry does not declare, a `--params-json` entry that
is not a JSON string, an empty `root`, a `root` directory that does not
exist, a `root` inside the weave it would create a member of, or a name
supplied through more than one spelling (the address's own three-segment
shorthand, `--param`, and `--params-json` all write into the same map, and a
name given twice is a disagreement about intent rather than a precedence
question a default could answer silently).

**Why.** Each of these would silently create something other than what the
operator asked for — a directory materialized from a typo, a parameter no
registry reads, an upstream the weave itself would walk, delete, and report
on as one of its own members, or a value picked by unstated precedence
between two the operator gave.

**Exits.** Correct the named parameter and re-run. A relative `root` is not
refused: it resolves against the directory rwv runs in (the `-C` or `-w`
directory when one is given), and the messages name the absolute path it
resolved to. For a `root` that does not exist, create it first; for one inside the weave, choose a directory outside
it; for a name given twice, supply it in only one spelling.

### `wrong-address-flag`

**Condition.** An addressing flag was given the other flag's argument shape.

**Why.** `-C` takes a path and `-w` takes a flat address. Each is unambiguous
alone; swapped, one would resolve to nothing and the other to the wrong
checkout. One token covers both directions because it is one mistake seen from
two ends.

**Exits.** `-C <path>` for a directory, `-w <project>--<name>` for a recorded
workweave.

### `wrong-checkout-kind`

**Condition.** The verb is defined for the other kind of checkout.

**Why.** Some verbs act on the primary weave and some on a workweave, because
the state they change lives at one and not the other. Running one in the wrong
place would write state that its own reader never looks for.

**Exits.** `cd` to the checkout the verb is defined at — the message names
which and where it is. `push` is defined at both.

**Where this sits.** [Workweave hierarchy](../explanation/joints/workweave-hierarchy.md).
