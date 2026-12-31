# rwv lock

## Purpose

Record where the member checkouts are as the pins of `rwv.lock`. No network
access, no integration hooks, no manifest mutations. `lock` is a pure
local operation: it reads each acted-on member's HEAD from disk and writes
it into the project's `rwv.lock`, moving a pin forward only.

### What each entry records

Every entry is the commit id HEAD is on, never a tag or branch name, even
when a tag points at HEAD. A name can be moved or deleted after the lock is
written; a commit id cannot, so the lock resolves to the same tree however
the names around it change. The same holds for every writer of the lock,
including the `rwv sync` path that writes it internally and `rwv update
--remote`.

An entry pinned by a tag or branch name, which rwv 0.23.0 and earlier
wrote, is `unmigrated` `below-floor`: every verb that writes the lock, `lock`
among them, refuses it and writes nothing, naming the bridge, rwv 0.27.2's
`rwv lock --commit`, which records the commit id each name points at and
keeps every pin.

### What `lock` moves, and what it refuses

`lock` records each member it acts on (every member, or those `--repo`
selects) at the commit its checkout is at, judged against the pin the lock
holds for it. Every other pin stays as it was.

- **Forward** (the checkout is ahead of its pin): recorded.
- **Set by a person**: left where it is and named, whatever is checked out,
  and the other members are recorded. A person set a pin with `rwv member
  pin`, to another commit than the one checked out at that moment, or typed
  it into the lock. The run names `rwv member pin <m> HEAD --commit`, which
  pins what is checked out; from there the pin goes on with the checkout.
  Where the project's history is cut off (a shallow clone) and nobody can
  say who set a pin, it is left the same way, with the line that fetches the
  rest.
- **No pin** (the lock has no entry for the member, or no lock file; or the
  member has no commit yet): the member keeps none, and the run reports `pin`
  `none`. A first pin comes from a
  verb that names the commit: `rwv member add`, `rwv member pin`, `rwv
  update --remote`.
- **Rewritten** (the branch stood on the pin and was moved off it by a reword, an
  amend or a rebase): the pin follows, and one line names the old commit and
  each other live lock that still pins it. Git keeps the old commit as after
  every amend, so no restore point is made.
- **Backward**: refused as `pin` `backwards`, with or without `--repo`, before
  anything is written. The lock follows where something stands in the old
  commit's place. Where nothing does, because the checkout is behind its pin or
  its tip is in the target, the work is gone and not rewritten. The refusal
  prints the git line that brings it back, and `rwv member pin <m> HEAD
  --commit`, which says that you meant it. It refuses too where the target has
  the pinned commit, where git no longer knows that the branch once stood there
  (a long time ago, or on a branch deleted and made anew), and where the pin is in no ref here. Else a pin
  moves backward only by name: `rwv member pin <m> <rev> [--commit]`, a setter,
  or a hand edit of the entry that `lock --commit` commits, which is reported
  `re-pinned`.
- **A lock that does not parse**: refused, naming what puts its pins back. A
  lock a newer rwv wrote is refused naming the upgrade.
- **Not the member's checkout**: in a workweave, a full clone, a checkout of
  another clone or a link may stand in the place of a member's checkout. Where
  its pin would move, that is refused, naming what stands there and whether
  the weave's own clone lacks its commit. A checkout with a stopped rebase,
  merge or bisect in it is refused as `edits` `mid-operation`.
- **Not aligned** (the member is not where the checked-out branch's record
  puts it): refused on the `alignment` axis, with `rwv update` as the choice.
- **Detached workspace or project repo**: refused (`alignment` `project
  detached`).
- **A project folder that is no repository, or has no commit yet**: refused, with
  or without `--commit`. Make it one and commit `rwv.toml` there once (git:
  `git init`).

Every member is judged before `rwv.lock` is written, so a refusal changes
nothing, and all refusals are reported together. The lock, the commit and all
that goes with it are written whole or not at all: a hook that refuses the commit
leaves `rwv.lock` as it was, and what a kill cuts short is finished or taken back
by the next `rwv` command that writes.

A forward move over commits no remote-tracking branch reaches names them
when another project's lock for the member does not pin them. That
project's `rwv status` then reports the member as `pin` `ahead` with the
fact `pinned-by`.

### A change only this configuration holds

On a declared branch, a member's entry may name a branch other live weave
branches declare too, such as `main`. A commit made in that member while this
branch is checked out lands on the shared branch, so every configuration
declaring it would carry it. `rwv status` reports the member as `pin`
`unpinned` and offers both readings, and `rwv lock` names the second when it
records such commits:

- `rwv lock --commit` records them on the shared branch, as a fix every
  configuration is meant to take.
- `rwv member split-branch <m>` keeps them on this branch: see
  `rwv explain member`.

### Lock as derived state

`rwv.lock` is derived state: every pin is a commit a member repo holds,
read from disk by the verbs that write it. This has two practical
consequences:

1. A hand edit of a pin is a person's: `lock` leaves it, and `lock --commit`
   commits it with the record `rwv member pin` writes.
2. A merge of two locks takes each pin three ways against the merge base's
   lock, through the lock merge driver that `rwv init` and `rwv clone` install
   (`rwv doctor` reports its absence as `missing-lock-merge-driver`). A pin
   both sides moved to different commits is left between conflict markers,
   and the lock is then `edits` `lock unresolved`: every project verb refuses
   until you resolve it to the pins you mean and mark it resolved. `rwv sync`
   and `rwv land` hold the driver and settle the lock themselves.

### When to run `lock`

Run `rwv lock` after committing changes across member repos (or in a
single repo) to record the new cross-repo state. Common patterns:

- Manual cross-repo feature: commit in each affected repo, then `rwv lock`
  to capture the joint state.
- After a hand edit of `rwv.toml`: `rwv lock --commit` commits the whole file,
  `[integrations]` and `[workweave]` included, with `rwv`'s part of each other
  file as that `rwv.toml` asks for. A changed `url` relinks the member's branch,
  or is reported waiting for a fetch, naming `rwv fetch`; a changed `role` sets
  the write bits of the member's files; a hand-added member gets its first pin,
  and refuses where its clone isn't there yet, naming `rwv update`. A changed
  `branch` takes the member there and pins it at the branch's tip, as `rwv member
  set-branch` does; it refuses where the branch exists nowhere, naming `rwv
  fetch`. A pin a person set stays where the new branch has its commit; where it
  hasn't, the run refuses, naming the `rwv member set-branch` line that moves both.
  Every refusal is judged before anything is
  written. The `member` verbs commit their own change.

Do **not** run `rwv lock` in place of `rwv update --remote`. `lock` records
*current local HEADs*; `update --remote` fetches from the network and advances
tips. If you want the latest upstream commits, use `rwv update --remote`.

`rwv clone` and `rwv update` never write the lock: a member the lock has no
entry for is left unpinned, and `rwv member pin` or `rwv update --remote`
gives it a pin.

### Stale-lock relationship

A checkout that does not stand at its pin (`rwv doctor` finding `pin`,
sub-kinds `ahead`, `unpinned`, `behind` and `diverged`) means the current repo
HEADs no longer match what `rwv.lock` records. Running `rwv lock` clears it for
a checkout ahead of its pin or rewritten off it; any other is cleared by `rwv
member pin <repo> HEAD` (pin the checkout by name) or `rwv update` (move the
checkout to the pin). A member the lock has no entry for is `pin` `none`, and `rwv lock` gives it
none.

`rwv doctor --locked` is the scriptable precondition check: zero exit iff
every repo tip matches the lock.

## Invocation

```
rwv lock [--dirty] [--repo <selector>]... [--commit [-m <MSG>]] [--project <name>]
rwv lock --merge-driver <BASE> <OURS> <THEIRS>
```

- `--merge-driver <BASE> <OURS> <THEIRS>` — plumbing that git runs as the lock
  merge driver: it merges the pins of the three files three ways and writes the
  result over OURS. A merge it cannot settle writes both locks between conflict
  markers over OURS and exits 3; after any other status git merges the text of
  the lock.

- `--dirty` — skip the uncommitted-changes check. By default, `lock` refuses
  to record any repo with uncommitted changes to tracked files (recorded
  for the next commit or not), because that content has no SHA and cannot be reproducibly
  recovered. Untracked files never refuse: they cannot change HEAD. `--dirty`
  bypasses the check; use only when you deliberately want to record an
  in-flight state (e.g., a workweave that hasn't been cleaned up yet).
- `--repo <selector>` — record only the members the selector matches (an exact
  path, `glob:<pat>` or `re:<pat>`; repeat for union). It only narrows: it
  moves no pin backward. A selector matching no member refuses with
  `repo-not-in-manifest`.
- `--commit` — commit `rwv.lock` in the project repo as it is written,
  with an auto-generated message listing which repos advanced or were dropped. A
  `rwv.toml` with uncommitted changes, or one never committed, goes into the
  same commit: the lock is derived from the manifest, so a membership edit and
  the relock it calls for are one change. The message then also names
  `rwv.toml` (`lock: refresh 2 repos, record rwv.toml`, `lock: drop <repo>` for a removal, or `lock: record
  rwv.toml` when no pin moved). Uncommitted changes to other files
  of the project repo, untracked ones included, stay out of the commit and as they are,
  named in one line; of a file `rwv` writes a part of, such as `Cargo.toml`, that
  part is written anew where it is not the committed one, and goes in; yours stays. What is marked for commit of `rwv.toml` or `rwv.lock`,
  and is neither in the last commit nor in the file, is kept as a restore point
  first. A lock commit that a kill of `rwv member set-url`, `rwv update
  --remote --commit` or the like cut short is finished first; any other
  interrupted write in the project repo refuses before `rwv.lock` is written,
  naming the verb that finishes it.
- `-m, --message <MSG>` — the commit message for `--commit`, in place of the
  generated one. Without `--commit` it is a usage error (exit 2).
- `--project <name>` — operate on this project rather than the active project.
  Does not change `.rwv-active`.

Run `rwv lock --help` for the full clap surface.

## Output

`Wrote <path>` to stderr on success (one line naming the lock file written),
then a line for each pin that follows a rewritten branch and the
`pin` `none` lines for the members that keep no pin.

When `--commit` is set, also prints `Committed rwv.lock`, or `Committed rwv.lock,
rwv.toml` when the manifest went into the commit (or `Lock unchanged, nothing to
commit.` if nothing changed).

## Exit codes

- `0` — lock written successfully.
- `3` — the lock is written, and committed where asked, and something stays as it
  is, named with why: a pin a person set, at another commit than its checkout's; a
  member whose `branch` was changed by hand to one that takes in from a branch of
  another name; a
  file of yours that a command cut short earlier had moved aside; with `--commit`
  also a part of `rwv`'s that you changed, or a file or link of yours where one of
  `rwv`'s belongs.
- any other — workspace could not be resolved, a manifest or lock that does not
  parse, a repo has uncommitted changes (without `--dirty`), a pin would move
  backward or be taken from what is not the member's checkout, a member is not
  aligned, a `branch` changed by hand can't be followed, a hook refused the commit, or a git
  operation failed. Nothing is written.

## Examples

Record current HEADs:

```
rwv lock
```

Pin a checkout that is behind its pin, by name:

```
rwv member pin github/acme/server HEAD --commit
```

Record and commit in one step:

```
rwv lock --commit
```

Commit under your own message:

```
rwv lock --commit -m "pin web-app for the 1.4 release"
```

Record even when repos have uncommitted changes:

```
rwv lock --dirty
```

## Refusals

| Axis | State | When |
|---|---|---|
| `edits` | `dirty` | for a member, without `--dirty` (tracked changes only) |
| `edits` | `drift left in place` | for a checkout whose edits it judges |
| `edits` | `moved and edited` | for a checkout whose edits it judges |
| `edits` | `unresolved` | for a checkout whose edits it judges |
| `edits` | `set back` | for a checkout whose edits it judges |
| `edits` | `carry interrupted` | for a checkout whose edits it judges |
| `edits` | `submodule behind` | for a checkout whose edits it judges |
| `edits` | `submodule at another commit` | for a checkout whose edits it judges |
| `edits` | `mid-operation` | for a member not where it would put it or read it |
| `edits` | `commit mid-operation` | with `--commit`, as it commits the project repo |
| `name` | `no-such-branch` | with `--commit`, for a declared branch a hand edit named that exists nowhere |
| `pin` | `backwards` | with or without `--repo` |
| `target` | `unrecorded` | for the project repo's checked-out branch |
| `target` | `unreadable` | wherever it judges it |
| `alignment` | `on branch` | for a member it would pin |
| `alignment` | `on branch with stray commits` | for a member it would pin |
| `alignment` | `detached` | for a member it would pin |
| `alignment` | `detached with unpushed commits` | for a member it would pin |
| `missing-lock-merge-driver` | `attribute absent` | before it writes anything |
| `missing-lock-merge-driver` | `config absent` | before it writes anything |

## Common errors

- *repo has uncommitted changes to tracked files; commit or use --dirty to override* — one or
  more repos have edits to tracked files. Commit the changes, or pass
  `--dirty` to record the committed portion of HEAD anyway.
- *workspace could not be resolved* — CWD is not inside a weave or workweave;
  run from within the workspace.
- *pin backwards* — a member's HEAD does not descend from the pin, and nothing
  says that it was rewritten from it. `rwv member pin <repo> HEAD --commit` pins
  the checkout by name, and the pin goes on with it; the git line, where one is
  printed, brings the pinned commit back.
- *pin none* — the lock has no pin for a member. `rwv member pin <repo> <rev>
  --commit` gives it one.
- *target unrecorded* — the checked-out branch of the project repo has no record
  of how it is used, so this verb, which locks, refuses before changing
  anything. The record may be published but not yet fetched (`rwv fetch`);
  otherwise say how the branch is used with `rwv branch set-mode`.
