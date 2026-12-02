# rwv pull

## Purpose

Take in what the remotes hold: run the pruning fetch of every repo, fast-forward
the project branch to its upstream, then run `rwv update`, so the members are
aligned to the lock the project branch now holds.

A branch that is behind its upstream takes it in; one that is at its upstream,
ahead of it, or has no upstream has nothing to take in; one that has diverged —
each side holding commits the other lacks — is refused with nothing changed, as
`push-branch` `diverged`, unless `--merge-upstream` merges it or
`--reset-to-upstream` moves it to its upstream.

`--merge-upstream` merges the branch with its upstream, first parent the
upstream. The merged `rwv.toml` is read before anything moves; each member whose
pin both sides changed under one declared branch merges the other side's pin into
its branch; a member the merge drops is pruned once every member has merged; and
the project commit is written last, carrying the relock: each merged member at
where its merge ended, every other member at the pin the side that changed it
holds. A path a repo declares derived (`<path> merge=rwv-ours` in its
attributes) that both sides changed takes the upstream's version, in the
project repo and in each member, as a rebase onto the upstream would; any other
path both sides changed conflicts. A conflict stops with the backend's hint up
to marking it resolved;
`rwv pull --continue` resumes and `rwv abort` restores everything the operation
moved. `--reset-to-upstream` keeps the tip it leaves in a restore point (`rwv restore-point
list`) and refuses where the upstream is gone, a record lands into the branch, or
the checkout has edits.

1. **Fetch.** The same pruning fetch as `rwv fetch`, of the project repo and
   every member. A repo the fetch could not complete refuses the pull before
   anything is taken in; `rwv update` aligns the members to the lock as it
   stands without the network.
2. **The project branch.** Before it moves, the project repo is judged for
   a VCS operation in progress, an uncommitted `rwv.toml` or `rwv.lock`, and
   uncommitted changes to files the fast-forward would overwrite (`edits`),
   and the upstream tip's `rwv.toml` is read: one that does not parse
   (`unparseable-project at`) refuses before the branch moves, as `rwv sync`
   refuses the same commit; each refuses. Other uncommitted changes stay as they are, named in one
   line. A branch behind its upstream then fast-forwards,
   and `pull` reports what the commits it took in changed:
   - `re-pinned <member>: <was> -> <now>` for each member whose pin the pulled
     lock moves to a commit that does not descend from the old one;
   - `member-changed <member>: …` for each member entry the pulled `rwv.toml`
     adds, removes or changes, with each changed field and both values.
3. **Update.** `rwv update`, narrowed by `--role` and `--repo`: members missing
   on disk are cloned, and the rest are aligned with the branch as it now
   stands: each member where its record and the lock, as the branch now holds
   them, say. It writes no lock.

## Invocation

```
rwv pull [--merge-upstream] [--reset-to-upstream]
         [--project <name>] [--role <role>]...
         [--repo <selector>]... [-j <N>] [--json] [--no-materialize]
rwv pull --continue
```

- `--role` / `--repo` — limit the update of step 3 to a subset of the manifest.
  Repeat for union. The fetch of step 1 covers every repo.
- `--project <name>` — operate on this project instead of the active project.
  Does not change `.rwv-active`. A member `<name>` shares with the active
  project that is not aligned for `<name>` refuses the update of step 3, as for
  `rwv update`.
- `-j <N>` — run up to `N` per-repo workers in parallel. Default:
  `min(nproc, 8)`.
- `--json` — emit machine-readable output (see Output below).
- `--no-materialize` — as for `rwv update`.
- `--allow-conflict-markers <path>` — with `--continue`: accept the
  conflict-marker lines a file marked resolved holds in this path of a repo, as
  a file that holds such lines on purpose does. Repeat per path. Without it, a
  file marked resolved that still holds a marker refuses the resume.
- `--abandon-interrupted` — with `--continue`: end each write the operation
  began that a kill or a failed step cut short and that can no longer be
  finished, because the checkout moved since. The checkout is left as it
  stands, what the write held is kept as a restore point (`rwv restore-point
  list`), and the operation goes on.

Run `rwv pull --help` for the full clap surface.

## Output

Default text output is the fetch's lines (`rwv fetch` documents them), one line
for the project branch (`rwv pull: projects/<name>: took '<branch>' from <was>
to <now>`, or the reason there was nothing to take in), the reports of step 2,
and the lines of the update.

Under `--json`, `pull` emits a single envelope when every step is done:

```
{
  "$schema": "<url>",
  "fetched":  [ { "path": "...", "status": "fetched", "moved": [ ... ] }, ... ],
  "project":  { "path": "projects/<name>", "branch": "main", "result": "advanced", ... },
  "outcomes": [ { "path": "...", "status": "ok" }, ... ],
  "placements": [ ... ],
  "skipped": [ ... ]
}
```

`fetched` holds the records of `rwv fetch --json`'s `repos`, and `outcomes`,
`placements` and `skipped` the update's, as `rwv update --json` has them.
`project` carries `path`, `branch` (absent when the project repo is detached),
`result` (`advanced`, `even`, `ahead`, `no-upstream` or `detached`), `from` and
`to` for `advanced`, `re_pinned` (`path`, `from`, `to`) and `member_changes`
(`path`, `change`, `fields`).

Schema:

https://raw.githubusercontent.com/cwalv/repoweave/v0.27.2/docs/reference/schemas/pull.json (`rwv explain pull --schema` prints it in full)

## Exit codes

- `0` — every step completed.
- `1` — a refusal stopped the pull: a repo the fetch could not complete, a
  project branch that has diverged, an upstream whose `rwv.toml` does not
  parse, uncommitted changes the fast-forward would disturb, or any refusal of
  the update.

## Examples

Take in the project branch and align the members to its lock:

```
rwv pull
```

Narrow the update to one member:

```
rwv pull --repo github/acme/server
```

## Common errors

- *push-branch diverged* — the project branch and its upstream each hold
  commits the other lacks. `--merge-upstream` or `--reset-to-upstream`
  takes it in.
- *edits dirty* — the project repo has uncommitted changes to files the
  fast-forward would overwrite, listed; commit or set them aside, then rerun.
- *unparseable-project at* — the upstream tip's `rwv.toml` does not parse, so
  nothing is taken in; a commit on the upstream branch that makes it parse
  fixes it.
- *pull could not complete the fetch* — a remote was unreachable or refused;
  `rwv update` aligns the members to the lock as it stands.
- *target unrecorded* — the checked-out branch of the project repo has no record
  of how it is used, so this verb, which aligns members, refuses before changing
  anything. The record may be published but not yet fetched (`rwv fetch`);
  otherwise say how the branch is used with `rwv branch set-mode`.
