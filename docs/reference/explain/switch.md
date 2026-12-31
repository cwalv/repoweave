# rwv switch

## Purpose

Put the project repo on a weave branch and align the members to it, in the
workspace you are in; or detach the workspace at a revision. It is the verb for
moving between branches the weave already has: `rwv branch create` makes a new
one, `rwv update` aligns members for the branch already checked out.

A branch's **record** says how it is used (see `rwv explain branch`), and
`switch` reads it:

- A recorded branch reopens bare: `rwv switch feat-x`. A feature's `owned` and
  `fork` members move onto branches named after it; a `declared` branch's
  members move to the branches its `rwv.toml` entries declare.
- An unrecorded branch is never opened by guess or by flag: it is refused as
  `target` `unrecorded`, naming `rwv fetch` and `rwv branch set-mode`. Record it
  with `rwv branch set-mode <W> feature --target <T>` or `rwv branch set-mode <W>
  declared` (which work for a branch local or only on a remote), then open it.
- `<W>` may exist locally or only on a remote as last fetched; a remote-only
  branch is created from the remote's copy, taking in from it.
- A feature whose `owned` or `fork` member has a branch of its name that a
  live weave branch declares is refused as `name` `declared`, and one another
  project's feature of that name uses for a member both list as `name`
  `feature`. A collision that arrives after the feature was opened refuses
  the verbs that align or publish it the same way, naming `rwv branch rename`
  and `rwv branch set-mode <W> declared`.

`rwv switch` with no branch is refused: aligning members for the checked-out
branch is `rwv update`.

## What it checks first

Every repo it would move is judged before anything moves, and every refusal is
reported together. The project repo moves as the VCS moves it, carrying edits
the move does not overwrite; a member that holds edits moves the same way.

The project repo, every member and what the workspace records of them move
together: a switch that is killed or fails on the way is finished or taken back
whole by the next command, which says so. Members with no checkout yet, and a
submodule whose files or commit have to be fetched, follow once the rest is done.

An interrupted write of another kind in the project repo or a member refuses,
naming the verb that finishes it.

- a branch checked out in another workspace is refused (`checkout`), naming the
  workspace and `rwv switch` there, or `rwv workweave delete`; `--detach <rev>`
  is the way to look at it
- an operation in progress in a repo it would move is refused (`edits`
  `mid-operation`)
- edits the move would overwrite are refused (`edits` `dirty`), and so is a new
  or ignored file that stands where the move brings one, unless it has the very
  bytes the move brings
- a lock file a tool writes, such as `Cargo.lock`, that was changed since is
  kept in a restore point and then written: the output names it, with the line
  that brings it back. One that was removed is refused as an edit
- an uncommitted `rwv.toml` or `rwv.lock` is refused (`edits` `rwv.toml or
  rwv.lock uncommitted`), naming `rwv lock --commit`; in a detached project repo
  it names `rwv branch create`, which carries both files
- a member that cannot move is refused as `alignment` reports it: commits it
  would leave on no other branch (`on branch with stray commits`), a detached
  HEAD holding unpushed commits
- a member that would have to go to a branch that takes in from a branch of
  another name is refused (`push-branch` `foreign upstream`). One that is on that
  branch already stays there and is named, and the exit is 3
- in a primary that presents another project, a member both list is refused where
  it would have to move
- in a workweave, a pin that the member's clone lacks is fetched first; where no
  remote has it, the switch refuses. A primary fetches nothing: the member stays
  where it is and is named with the line that fetches the pin, and the exit is 3
- a project `rwv.lock`, in the project repo or on the branch it switches to,
  that does not parse is refused (`unparseable-project` `malformed`), naming the
  file and what mends it; nothing moves
- a branch the project repo lacks is refused (`name` `no-such-branch`), naming
  `rwv fetch`; where a member has it, that member is named with the way to look
  at it without a weave branch

From a detached project repo, the commits its HEAD holds that no branch reaches
are kept as a restore point (`rwv restore-point list`) before it moves. The project repo is
never left detached by a branch switch: only `--detach` does that.

## `--detach <rev>`

Detaches the project repo at `<rev>`, and every member at the pin the project's
lock holds at that revision: the workspace is a detached workspace. No record is
written, and `rwv update` keeps it detached. A branch another workspace has
checked out can be looked at this way. Switching onto a branch again leaves it.

## Onto a branch an earlier release wrote

A branch whose `rwv.toml` names member-entry keys an earlier release wrote is
switched onto and the run stops before any member moves, refused as
`unmigrated` `member-keys`; `rwv doctor --migrate` rewrites the file.

## Invocation

```
rwv switch <W> [--project <name>]
rwv switch --detach <rev> [--project <name>]
```

Run `rwv switch --help` for the full clap surface.

## Output

`switched to <W>` once the project repo and the members have moved, then the alignment
`update` reports, under the `rwv switch` prefix: `moved from <branch>`, `checkout` facts, and
each member left where it was with its choices. `--detach` prints `detached at <rev>`. A record
of `<W>` that changed since this workspace last had it checked out is told, and so is each
`rwv.toml` entry whose change is not yet published.

## Exit codes

- `0` — the workspace is on the branch (or detached) and the members are aligned.
- `3` — the same, but for a member that stays as it is, which the output names with what
  to do: one with something else in the place of its checkout in a workweave, as
  `rwv explain update` lists, one at another commit than a pin its clone lacks, one on a
  branch that takes in from another name, a submodule that can't follow, or a
  `post-checkout` hook that failed.
- non-zero — a refusal, listing every repo judged, or a branch whose `rwv.toml`
  needs `rwv doctor --migrate` before its members can move.

## Examples

Go back to `main` and forward again, in the workspace you are in:

```
rwv switch main
rwv switch feat-x
```

Open a branch made by hand: record it, then switch to it:

```
rwv branch set-mode hotfix feature --target main
rwv switch hotfix
```

Look at a commit without a branch:

```
rwv switch --detach v1.2.0
```

## Refusals

| Axis | State | When |
|---|---|---|
| `edits` | `dirty` | for a member it would move |
| `edits` | `drift left in place` | for a checkout whose edits it judges |
| `edits` | `moved and edited` | for a checkout whose edits it judges |
| `edits` | `unresolved` | for a checkout whose edits it judges |
| `edits` | `set back` | for a checkout whose edits it judges |
| `edits` | `carry interrupted` | for a checkout whose edits it judges |
| `edits` | `submodule behind` | for a checkout whose edits it judges |
| `edits` | `submodule at another commit` | for a checkout whose edits it judges |
| `edits` | `mid-operation` | for a member not where it would put it or read it |
| `edits` | `rwv.toml or rwv.lock uncommitted` | wherever it judges it |
| `checkout` | `in another workspace` | for a project branch checked out in another workspace |
| `push-branch` | `foreign upstream` | for a member it would move onto that branch |
| `name` | `no-such-branch` | for a branch the project repo lacks |
| `name` | `reserved` | wherever it judges it |
| `unparseable-project` | `malformed` | when the `rwv.lock` of the project repo, or of the branch it switches to, does not load |
| `unparseable-project` | `commit` | to a commit |
| `target` | `unrecorded` | for a branch with no record |
| `alignment` | `on branch` | for a member it would move |
| `alignment` | `on branch with stray commits` | for a member it would move |
| `alignment` | `detached` | for a member it would move |
| `alignment` | `detached with unpushed commits` | for a member it would move |

## Common errors

- *target unrecorded* — the branch has no record. Run `rwv fetch` (its record
  may be published but not yet fetched), or record it with `rwv branch set-mode`,
  then switch.
- *checkout* — the branch is checked out in another workspace (named).
- *edits* — a repo it would move holds an operation in progress, edits the move
  would overwrite, or an uncommitted `rwv.toml` or `rwv.lock`.
- *has untracked file(s) that would be overwritten* — an ignored file stands
  where the move brings one. Move or remove it, then rerun.
- *name no-such-branch* — the project repo has no such branch, locally or on a
  remote as last fetched.
- *unmigrated member-keys* — the branch's `rwv.toml` uses keys an earlier
  release wrote; the project repo is on it, the members are not moved;
  `rwv doctor --migrate` rewrites the file.
