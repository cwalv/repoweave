# rwv restore-point

## Purpose

List, drop or prune the **restore points** rwv keeps. A restore point is a ref an rwv verb
makes before any step that would leave a commit or an uncommitted edit
unpreserved — reached by no branch, no remote-tracking branch and no other
restore point. It holds work you consented to discard, so that discarding it is not
losing it.

Restore points are made by:

- `rwv workweave delete --discard-unlanded` and `rwv branch delete
  --discard-unlanded`, which keep each branch they delete that had not landed
  at its tip, and the commits a detached HEAD holds that no branch reaches;
- `rwv workweave delete --discard-uncommitted`, which keeps each checkout's
  uncommitted edits as a commit on its HEAD (untracked files included, ignored
  ones not);
- a `rwv workweave create` that fails, which keeps what was edited, or
  committed on no branch, in a checkout meanwhile;
- `rwv abort`, which keeps the tip it resets a branch from, where that tip
  holds a commit no other branch reaches, in the branch's one slot
  `<branch>/aborted`, and the working copy it discards in a checkout in the
  checkout's one slot `<branch>/aborted-working-copy`; the next abort that
  keeps something there overwrites the slot;
- `rwv sync` and `rwv land`, which keep the old tip of a branch they rebase,
  marked `rebased`, until the operation has finished;
- `rwv sync --reset-to-target`, `rwv pull --reset-to-upstream` and `rwv update
  --remote --reset-to-upstream`, which keep the tip of the branch they move to
  another commit;
- `--abandon-interrupted` of `rwv sync`, `rwv land`, `rwv pull` and
  `rwv update`, which keeps what each write it ends held;
- `rwv fetch`, which keeps the old tip of a remote-tracking branch the remote
  rewrote, marked `superseded`, so work built on it stays reachable and is not
  counted as unpushed;
- `rwv doctor --fix`, which turns a starting state no operation owns any more into
  one when the starting state is the last thing reaching its commits.

A restore point is named `<branch>/<id>`: the branch it backs up (`HEAD` for a
detached HEAD) and an id that begins with the mark, if it has one, and ends
with the abbreviated id of the commit it holds. Making the same restore point twice
names the same one. An abort slot's id is its mark alone. It stays until it is dropped. No verb drops one of its own accord, with these
exceptions: a `rebased` restore point that a `sync` or `land` made is dropped
by that operation once its rebased commits hold the work, and by `rwv abort`
once the branch is back at its tip; an abort's slot is overwritten by the next
abort that keeps something there. Nothing else but `rwv restore-point` drops one.

### What `list` shows

For each repo of the project that holds a restore point — the project repo as
`projects/<name>`, a member by its path — one line per restore point: its name, the
commit it holds, `[superseded]` for a tip a fetch found the remote had rewritten away, `[rebased]` for a
branch a rebase rewrote, `[aborted]` and `[aborted-working-copy]` for abort's slots, and `[redundant]` when a branch or remote-tracking
branch reaches everything the restore point holds, so dropping it loses nothing.
Under each line, the commits it holds that no branch reaches, newest first.
That list is what is lost if the restore point is dropped. `list` reads refs as last
fetched and contacts no remote, and runs while an operation is in progress.

### What `drop` and `prune` refuse: the pin rule

No restore point is dropped when that would leave a **live pin** reached by no branch,
no remote-tracking branch and no restore point. A live pin is a member's commit in an
`rwv.lock` at the tip of any local or remote-tracking branch of any project's
repo in the weave — every project, not only the one the verb runs in, because a
member's clone is shared. A branch with no lock is no weave branch and pins
nothing.

The refusal is a `pin` `would be unreachable` finding, listing each commit with
the locks that pin it, and nothing is dropped. The ways out are the ones it
prints: publish the work (`rwv push`), or publish the commit under a branch name
you choose so a branch reaches it, then drop.

`drop`, `prune` and `restore` also refuse while an operation is in progress
(`rwv abort` or `--continue` first); `list` and `show` do not.

`drop` refuses a restore point that is the only home of versions rwv kept for
you, such as edits set aside or a carry's kept versions, naming
`--dropping-kept-versions`, the spelling that drops it anyway.

`drop` and `prune` never drop a restore point that a checkout's interrupted or
stopped operation names, with or without that flag. The refusal names the
checkout and what frees the restore point: finishing the operation, or walking
away from it with `rwv restore-point restore <repo> <name> --whole` there.

## Getting work back

`show <repo> <name>` lists the paths a restore point holds that differ from what
stands in this workspace's checkout, each with how it differs, and the commits
it holds that no branch reaches. With `-- <path>` it prints that version as
the checkout would write it; `--next-commit` prints the version recorded for the
next commit, and `--carried` the version a carry planned for the path.

`restore <repo> <name>` puts those versions back, and keeps what stands as a new
restore point, in one change: all of it is done, or none. Where nothing differs
it makes no restore point. What it can't bring back is left and named, or
refused by name before anything is written. `-- <paths>` narrows it to those paths, read from
the repo's top wherever you stand: a file, or a folder for all in it. A name that
neither the restore point nor the repo has refuses, exit 1, before anything is
kept or written; one where nothing differs is said to have nothing to restore.
`--next-commit` puts back the versions recorded for the next commit and leaves
the files as they stand, `--merge` merges each version onto what stands with the
restore point's own base, leaving a conflict as a conflict, and `--resolve`
writes a path that stands conflicted, replacing its conflict.

`restore <repo> <name> --whole` puts back the whole checkout as it stood when
the restore point was taken: every file and next-commit version, every entry the
restore point lacks removed, and the checkout detached where it was taken. It is
also the way to walk away from an operation that restore point belongs to, in
any state.

## Invocation

```
rwv restore-point list [--json] [--project <name>]
rwv restore-point drop <repo> <name>... [--dropping-kept-versions] [--project <name>]
rwv restore-point drop <repo> --all [--project <name>]
rwv restore-point prune [--project <name>]
rwv restore-point show <repo> <name>... [--json | --history] [--project <name>]
rwv restore-point show <repo> <name> [--next-commit | --carried] [--project <name>] -- <path>
rwv restore-point restore <repo> <name> [--next-commit] [--merge] [--resolve] [--json] [--project <name>] [-- <paths>...]
rwv restore-point restore <repo> <name> --whole [--json] [--project <name>]
```

- `<repo>` is a member's workspace-relative path, or `projects/<name>` for the
  project repo. No form drops across repos.
- `<name>` is a restore point as `list` shows it; `drop` takes at least one. `--all`
  drops every restore point of the repo instead, and is refused beside a name; a
  bare `drop <repo>` is a usage error that drops nothing. A name `list` does
  not show is reported and skipped, so a drop interrupted partway is finished
  by running it again.
- `prune` fetches every remote of every repo of the project with pruning, then
  drops each restore point that is `[redundant]`. A remote it cannot fetch is named,
  and that repo's remote-tracking branches are not counted: a restore point is dropped
  only on what a local branch or a confirmed fetch vouches for. A restore point that
  holds commits no branch reaches is never pruned.
- `--project <name>` acts on that project instead of the active one (does not
  change `.rwv-active`).

Run `rwv restore-point --help` for the full clap surface.

## Output

`list` prints one block per repo that holds a restore point, or `no restore points`. `drop`
and `prune` print `dropped <repo>: <name> (held <short id>)` for each restore point
they drop; `prune` prints `nothing to prune` when none is redundant.

`rwv restore-point list --json` emits one envelope, with `repos` listing only repos
that hold a restore point:

Schema:

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.4/docs/reference/schemas/restore-point.json (`rwv explain restore-point --schema` prints it in full)

`rwv restore-point show --history` lists, instead of what each restore point holds, every value its slot has held, newest first: the commit, when the store took it, and the verb that wrote it. An abort's slot keeps one value and the next abort replaces it; this is how an earlier one is found. With `--json` the entries are the `history` of each restore point, and `paths` and `held` are empty.

`rwv restore-point show --json` emits one envelope per run: each restore point named, the
paths it holds that differ from what stands, each with how it differs, and the
commits it holds that no branch reaches. With `-- <path>` the version is
printed as it stands, so `--json` is refused beside a path.

Restore point show schema: https://raw.githubusercontent.com/cwalv/repoweave/v0.28.4/docs/reference/schemas/restore-point-show.json (`rwv explain restore-point --schema` prints it in full)

`rwv restore-point restore --json` emits one envelope: the restore point that keeps what
stood before the restore, the paths written, the paths left with why, and,
for `--whole`, the commit the checkout stands detached at.

Restore point restore schema: https://raw.githubusercontent.com/cwalv/repoweave/v0.28.4/docs/reference/schemas/restore-point-restore.json (`rwv explain restore-point --schema` prints it in full)

## Exit codes

- `0` — listed, dropped, pruned or restored (including nothing to do).
- `1` — a refusal (the pin rule, an operation in progress, a name that neither
  the restore point nor the repo has), a repo whose restore points could not be
  read, or a drop that failed partway.
- `3` — a restore that left something as it stands, each named with why;
  everything else is restored.

## Examples

See what the restore points hold, then drop one:

```
rwv restore-point list
rwv restore-point drop github/acme/app proj--anon/3f2a9c1d5e7b
```

Drop everything a branch already reaches:

```
rwv restore-point prune
```

Keep a tip `abort` kept: publish it under a branch of its own before dropping
anything that reaches it.

## Common errors

- *pin would be unreachable* — a live lock in this project or another pins a
  commit only the restore points being dropped reach. The refusal lists the commit and
  the locks. Publish the commit (`rwv push`, or push it under a branch name) so
  a branch reaches it, then drop.
- *no restore point named `<name>`* — `list` does not show it: already dropped, or
  mistyped. Names include the branch (`<branch>/<id>`).
- *`<repo>` is no repo in this weave* — `<repo>` is a member path or
  `projects/<name>`; `rwv restore-point list` names the repos that hold restore points.
