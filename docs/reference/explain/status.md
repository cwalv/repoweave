# rwv status

## Purpose

Report per-repo workspace state for the active project (or all projects in a
weave): branch tip, lock SHA, lock relation, mid-operation state, the
checkout's uncommitted files, role, and URL. This is the orientation verb: it reads, and writes only the restoration
every verb makes first, when a workweave's marker or index disagrees with the
other two records of it. That restoration is announced on stderr as `rwv: ...`. Agents call it to decide what to do next (sync, recover from a mid-op,
inspect drift) without touching git plumbing themselves.

## Invocation

```
rwv status [--json] [--manifest-only] [--project <name>]
           [--role <role>]... [--repo <selector>]...
```

- `--json` emits machine-readable output (see Output below).
- `--manifest-only` lists the repos `rwv.toml` names and whether each
  checkout is on disk, and reads no checkout, lock entry or branch record. Each
  repo's `relation` is `not-read` or `missing`; `branch`, `tip` and `lock_sha`
  are empty, and nothing below the table is printed. It starts no git in any member repo.
- `--project <name>` reports status for the named project without changing
  the active project (`.rwv-active` is untouched).
- `--role` / `--repo` narrow the report to matching repos, in both the table
  and the `--json` `repos` array. The grammar is the one `fetch`, `pull`,
  `update` and `push` take: a bare `--repo` value matches a manifest path exactly,
  `re:<pat>` as a regex, `glob:<pat>` as a glob; repeated flags, and `--role`
  with `--repo`, combine as a union. With neither flag every repo is
  reported. A filter that names no repo of the project is refused (`no repo
  matched ...`, exit 1) and writes nothing.

Run `rwv status --help` for the full clap surface.

## Output

Default text output is a fixed-column table: one repo per row, with
`path branch tip lock: <sha> [<relation>] [<mid-op>] [edits: ...]`. The
`[edits: ...]` marker counts the checkout's uncommitted files: `changed`
(tracked files whose working copy differs from the version marked for the
next commit), `marked for commit`, `unresolved` and `untracked`; ignored
files are not counted, and a clean checkout shows no marker. `--json` carries
the same counts as each repo's `edits`. Status reports plain dirt; `rwv
doctor`'s `working-tree-drift` judges whether edits stand in the way of the
lock.

Where an `owned` or `fork` member of a checked-out feature holds commits beyond
its pin (`pin` `ahead` or `unpinned`), a line below the table reads `rwv land
records these pins:` and lists the members: a landing records them itself, so
no `rwv lock --commit` is needed first.

When this workspace owns an in-flight op (any verb `op` lists), or leases one to
another workspace, a header line prints ahead of the table: verb, op id,
phase, age, and the owning workspace, followed by the two remedies
(`--continue` from the owning workspace, or `rwv abort`). This is the same
disclosure the in-flight refusal makes on a conflicting mutation — `status`
surfaces it without changing anything, so a clean working tree in every repo is not mistaken
for "no op in progress".

Below the table, `status` prints what stands apart, reading refs as last
fetched:

- `<project> aligned for <branch>` (or `aligned detached`, or `aligned for no
  branch`): the branch the project's workspace last aligned its members for.
  It and the project repo's own `alignment` line print only without `--role` or
  `--repo`, which narrow the rest to the selected repos.
- One `alignment` line for each member that is not in its expected state, with
  the commits that a move off its branch would leave and the state's choices;
  one for a member carrying the fact `checkout` (its branch is checked out in
  another workspace, which is named, so it sits detached at its pin); and for
  the project repo, `project moved`, `project unaligned` or `project detached`
  against the aligned branch. A workspace state file that cannot be read is
  said so, and reads as absent.
- `record: <project> <branch>: <record>`, one for the project's checked-out
  branch, where `<record>` is `feature onto <target>, a <mode> branch`,
  `declared`, `unrecorded`, `conflict`, `cycle: ...` or `unreadable: ...`. When
  other branches land into this one it ends `; landed into by <b1>, <b2>`: the
  branches `rwv sync --recurse` takes this one into. An `unrecorded` line adds
  that `rwv fetch` brings a record published elsewhere, else `rwv branch
  set-mode <branch> declared` records it.
- `target record changed (<branch>)` for the project repo's checked-out branch
  when its record differs from the one this workspace last saw and this
  workspace did not write the change: the old and the new value, and whether
  it arrived by fetch or was written in another workspace of this clone.
  `rwv update` accepts it; `rwv branch set-mode` restores the old value. Like
  the `aligned for` line, it prints only without `--role` or `--repo`.
- One `edits` line for each member that is mid-operation, set back, or holds
  drift its checkout carries, with that state's choices. Such a member gets no
  `alignment` or `pin` line.
- One `pin` line for each other member whose HEAD is not at the commit the lock
  pins for it, with that state's choices: `none` (the lock has no entry for it),
  `unreachable`, `not on declared branch`, `behind`, `diverged` (which may offer
  `--reset-to-target`), `unpinned` (commits beyond the pin that nothing else
  holds, listed; it may offer `rwv member split-branch`) or `ahead` (commits beyond it that are pushed or
  pinned by another project's live lock, with the fact `pinned-by` naming the
  lock). While an op is in flight, lines print without choices.
- One `push-branch` line for each member whose checked-out branch needs
  attention, with that state's choices: `behind`, `diverged`, `gone`, `foreign
  upstream` or `no push target`. A branch `ahead` of its push branch is the
  ordinary state of work in progress and prints no line. A `gone` line prints
  only while the branch holds commits no remote-tracking branch reaches, and
  lists them.
- `operator branch <repo>  <branch>  <n> unpushed`, with ` (upstream gone)`
  where it applies, for each local branch of a member that holds unpushed
  commits nothing else accounts for: one that is checked out nowhere, is named
  after no recorded weave branch of any project in the weave, and is no
  declared branch of that member. Such a branch is legal, so no choice prints.
- `restore point <repo>  <name>  <tip>` for each restore point a repo holds, the listing
  `rwv restore-point list` gives.
- One line per `holds` entry: `<state> <says>` for a checkout another process is
  writing (`busy`), an rwv write was cut short in (`interrupted`), whose branch
  something outside it moved (`moved`: its files still hold the old tip's
  content, which the next verb that writes there replaces), or whose stop
  or cut-short write names a restore point that has lost its name
  (`unanchored`), naming the verb that ends it.
- One line for each `ignored_keys` entry: a key in a project's `ignore-if-unknown`
  list that this release does not know, or one it reads, whose entry the next
  write removes.

At the end, `next:` lines name the verb for what the table shows:
`rwv update` brings up the checkouts marked `[missing]`, and `rwv doctor --fix`
puts back the weave-root links the project declares.

Under `--json`, output is the envelope:

```
{
  "$schema": "<url>",
  "repos": [ { "path": "...", ... }, ... ],
  "unreadable_projects": [ { "project": "...", "error": "..." } ],
  "aligned": [ { "project": "...", "branch": "main", "detached": false } ],
  "judged": [ { "path": "...", "axis": "alignment", "state": "on-branch", "choices": [ ... ] } ],
  "ignored_keys": [ { "project": "...", "key": "...", "line": "..." } ],
  "records": [ { "project": "...", "branch": "...", "record": { ... }, "dependents": [ ... ] } ],
  "resolution": { ... },
  "holds": [ { "absolute_path": "...", "state": "busy", "says": "..." } ],
  "unreadable_op": "...",
  "operator_branches": [ { "path": "...", "branch": "...", "unpushed": 2, "commits": [ ... ], "gone_upstream": false } ],
  "restore_points": [ { "path": "...", ... } ],
  "op": { "id": "...", "verb": "sync", "phase": "replay", ... }
}
```

The `$schema` URL points to the committed schema artifact. Each element of
`repos` is a `RepoStatus` record: `path` (manifest-relative), `absolute_path`
(fully resolved), `branch`, `tip`, `lock_sha`, `relation`
(`ok`/`ahead`/`behind`/`diverged`/`no-lock`/`unknown`/`missing`/`unreachable`/`no-working-copy`,
and `not-read` under `--manifest-only`),
`mid_op` (`mid-rebase`/`mid-merge`/`mid-cherry-pick`/`mid-revert`/`mid-bisect`,
or `null`), `edits`, `role`, `url`, `project`, and in a workweave `parent`: the
recorded parent workspace's `path` and this repo's `tip` there.

`resolution` is how this invocation resolved its workspace, the same facts
the plugin environment carries: `workspace` (the primary weave root),
`workweave` (the identity, `<project>--<name>`, absent at the primary and for
a workweave no registry entry names), `workweave_unregistered` (present, `true`,
only for that last case; `rwv doctor --fix` registers it) and `project`
(absent where no project resolved).

`aligned` has one element for each project: the `branch` its workspace last
aligned for (absent where none is recorded or the workspace is detached),
`detached`, and `unreadable` with the reason when the state file could not be
read.

`judged` carries the `alignment`, `edits`, `pin` and `push-branch` lines above as the table's
generated choices: each element has the repo's `path`, the `axis` and `state`
it was judged on, its `facts` and its `choices`. Empty, not absent, when no
member stands apart.

`operator_branches` carries the `operator branch` lines: the member's `path`,
the `branch`, the count `unpushed`, the unpushed `commits` themselves (each
with its `sha`, `short` id and `subject`), and `gone_upstream`. `restore_points` carries the
restore points each repo holds, as `rwv restore-point list --json` does.

`unreadable_projects` lists each project whose `rwv.toml` or `rwv.lock` did
not load, with the load `error` naming the file and line; none of its repos is
in `repos`. The table prints a warning for each instead, and the exit code is
3. Empty, not absent, when every project loaded.

`unread` lists each read status set out to make and could not: its `subject`
(the project, or the member's path), the `reading` (`branch-records`,
`workspace-alignment`, `record-change`, `member-alignment`, `member-edits`, `member-branches` or
`member-pin`) and the
`error`. The table prints `rwv status: ... could not ...` for each instead.
Empty, not absent, when every read succeeded.

`op` is present only when this workspace owns or leases an in-flight op: an
`OpStatus` record carrying `id`, `verb` (`sync`, `land`, `pull`,
`update-remote`, `cherry-pick`, `member-move` or `adopt`), `phase` (`replay`,
`relock`, `advance-target`, `retire` or `move`), `started_at`, the `owner`
workspace (where `--continue`/`abort` must run), `source`, and `target` (absent
where the landing's target is checked out nowhere). Absent (not `null`) when no op is in progress.

Schema:

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.2/docs/reference/schemas/status.json (`rwv explain status --schema` prints it in full)

## Exit codes

- `0` — status read everything it reports on (independent of whether repos
  are drifted, ahead, behind, or mid-op — those are data, not failures).
- `3` — status rendered what it could read, and some of it could not be
  read: a project whose `rwv.toml` or `rwv.lock` did not load
  (`unreadable_projects`), a read listed in `unread`, a workspace state that
  does not read (an `aligned` entry's `unreadable`), or an operation record
  that does not read (`unreadable_op`).
- `1` — the workspace could not be resolved, or status could not run at all.

## Examples

Read all repos in the active project as JSON, pipe to jq:

```
rwv status --json | jq -r '.repos[] | "\(.path)\t\(.relation)"'
```

Find every repo that has drifted from its lock:

```
rwv status --json | jq '.repos[] | select(.relation != "ok" and .relation != "no-lock")'
```

Get absolute paths for all forks (e.g. to run a command across each repo):

```
rwv status --json | jq -r '.repos[] | select(.role == "fork") | .absolute_path'
```

## Common errors

- *workspace could not be resolved* — `cwd` is not inside a weave or
  workweave. Run from inside the workspace tree.
- *a project's `rwv.toml` does not parse* — its repos are absent from `repos`,
  `unreadable_projects` names the file and line, and the exit code is 3. Run
  `rwv doctor` (`unparseable-project`).
- `mid_op` set (`mid-rebase`, `mid-merge`, `mid-cherry-pick`, `mid-revert` or
  `mid-bisect`)
  — the repo is in the middle of a git operation. Resolve it before retrying
  mutating commands.
