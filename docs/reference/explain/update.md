# rwv update

## Purpose

Two forms of one verb:

- **`rwv update`** brings the weave up to the state the project records. It
  clones the members missing on disk and aligns each member present with the
  branch the project repo has checked out: the branch its record and member
  entries say, at the commit `rwv.lock` pins. It never advances a pin and never
  writes the lock.
- **`rwv update --remote`** advances each repo to the latest HEAD of its branch
  on the remote and records the advanced tips in `rwv.lock` (network bump). It
  is semantically analogous to `cargo update` / `npm update` — the form that
  mutates the lock by pulling fresh tips from the network.

Run `update` to reproduce a recorded state, or to repair a weave after members
drifted; run `update --remote` when you want to consume upstream commits;
`rwv fetch` downloads without moving anything, and `rwv pull` takes in the
project branch and then runs `update`.

## `rwv update`

It resolves the workspace from CWD, iterates the manifest of the active project
(or of `--project <name>`), and clones any repo whose canonical clone directory
is missing. This is the settled repair verb for a dangling reference (a
manifest entry pointing at a missing clone — reported by `rwv doctor`, or
surfaced by `rwv update --remote` / `rwv push` when they hit the missing
directory). `doctor --fix` intentionally does not auto-clone; network side
effects stay behind this explicit verb.

When no project is active and the weave holds exactly one project, `update`
updates that project and then activates it, as `rwv activate` would, also where
`--project` names it: so a clone that was cut short goes on. With zero or
several projects it refuses (`no-active-project`) unless `--project` names one,
which is then updated and not activated.

A member the project and the project the weave root presents both list has one
checkout. `update --project <name>` for a project the weave root does not
present moves none of those: one that is not aligned for `<name>` refuses the
run before anything moves — as `alignment` with the choice `rwv activate <name>
--update`, or as `edits` when it holds uncommitted changes — and members only
`<name>` lists align as usual. The same holds for `rwv pull --project <name>`
and `rwv update --remote --project <name>`.

Run in a workweave, `update` treats the canonical clones in the primary as the
store the workweave's worktrees share, not as checkouts to align. Where a
canonical clone lacks a revision the workweave's `rwv.lock` pins, it fetches
from that clone's remote, and where one is not on disk, it clones it at the
revision the primary's own `rwv.lock` pins (at the workweave's pin when the
primary pins none); no branch of theirs moves. It then gives the workweave its
worktree for every member it lacks —
nothing at the slot, or a checkout whose
worktree link dangles, which keeps its files. A symlink at the slot, a full clone or a
checkout of another clone is named and left as it is, with nothing written behind it;
once you have moved it out, `rwv update` makes the checkout. An `owned` or `fork` member's
worktree goes on the branch the workweave is on, at its own tip where the clone has
that branch, and on that branch created at the pinned revision where it does not;
a `dependency` or `reference` member's goes detached at the pinned revision where
another checkout is on its declared branch, and
carries no branch of the workweave's. A member with no pin starts at the tip of its
declared branch as last fetched, and is reported as `pin` `none`. It then aligns the workweave's members as
in the weave root. It does not write the workweave's `rwv.lock`, which records
the workweave's own worktrees; `rwv lock` does. It is the repair `rwv doctor` names
for a `workweave-drift` finding whose canonical clone does not hold the pinned
revision or is not on disk; one whose canonical clone holds what the worktree
needs, `rwv doctor --fix` gives back without the network.

The members go where they belong together: an `update` that is killed leaves all of
them where they were or all where they go, and the next `rwv` command says which. A
clone that is missing comes before that, each by itself, so those that came stay. What
one member lacks keeps none of the others: it is named with why, the others move, and
the run exits 3.

### What happens to a clone that is already present

A present clone is not skipped. `update` aligns it: it puts the clone in the
state the checked-out project branch expects, resolving the locked revision *in
that clone's own object store*. A switch, detach or advance an earlier `rwv
update` or `rwv switch` left cut short by a kill is finished first.

| Workspace and role | Expected state |
|---|---|
| A declared branch, or a `dependency` or `reference` member of a feature | On the branch its entry declares when that branch or its upstream reaches the pinned commit and the branch is not checked out in another workspace; else detached at the pin |
| A feature: an `owned` or `fork` member | On the feature's own branch, created at the pin where it is missing |
| A detached workspace | Detached at the pin |
| No lock entry for the member | On the declared branch as found; where it is found nowhere, left where it is |
| A pin no ref in the clone reaches | Left where it is |

The declared branch is found in the order the clone offers it: a local branch
with a same-named upstream is used; one with no upstream whose name a remote
has is given that upstream first; one taking in from a branch of another name
keeps the member where it is (`push-branch` `foreign upstream`); a branch only a remote has is
created from that remote, at the pin when the remote's branch reaches it and at
the remote's tip otherwise; a declared branch found nowhere is left alone and
the member is reported.

A member on its branch behind the pin is fast-forwarded to it. A member on its
branch ahead of the pin, or diverged from it, stays where it is. A member
detached because its branch is checked out in another workspace carries the
fact `checkout`, naming where; the branch is never moved, and no clone is
detached from a branch only the primary holds.

A project repo that is detached, in a workspace not made detached by `rwv
switch --detach`, refuses `update` as `alignment` `project detached`, as it
refuses `update --remote`; `rwv switch <branch>` or `rwv branch create`
leaves it.

### Which clones move

A clone moves by the VCS's branch switch, which keeps the commits of the branch
it leaves on that branch. An edit or a new file that the move does not touch goes
along; one in its way keeps the clone where it is. It moves when it is not stopped in an
operation, and:

- it is on the branch the workspace last aligned its members for, by the
  entries stored for it, or on a declared branch of that member, or on a branch
  named after a recorded weave branch; or
- it is on any other branch and every commit it holds is also reached by
  another branch, a remote-tracking branch or a restore point (it is then reported
  `moved from <branch>`); or
- it is detached and holds no commit that no branch or remote-tracking branch
  reaches.

Any other clone stays where it is and is reported on the `alignment` axis with
the commits that moving it would leave on no other ref, and the choices that
keep them. So is a clone with an edit in the way (`edits`) or one stopped
mid-rebase, mid-merge, mid-cherry-pick or mid-bisect that would have to move, and one
whose branch takes in from a branch of another name. `update` exits 3 for
these; once nothing is in the way, the same command takes the member along.

Three more states are reported, not refused, and `update` exits 0 for them:

- `pin` `not on declared branch`: the lock pins a commit that neither the
  member's declared branch nor its upstream reaches, so the checkout sits
  detached at the pin.
- `alignment` `unaligned`: the lock has no entry for the member and its
  expected branch is found nowhere, so its checkout stays where it is and its pin
  stays out of the lock.
- `alignment` `project unaligned`: the workspace has no record of the branch it
  last aligned its members for, or that branch is gone. `update` records it
  (see below).

After an update, the workspace records the branch it
aligned for, also where a member stayed for an edit or for its commits, but not where
one has no checkout or could not be read. It records the entries it aligned it by and the branch's record. A record
that differs from the one the workspace last saw, and that this workspace did
not write, is reported first as `target` `record changed`, with the old and the
new value; a run that stores state accepts it, printing the report once without
choices and `rwv update: accepted the new record of '<branch>'` on stderr, so
`rwv sync`, which refuses on such a change, then takes in the new target. It is the workspace's own state,
kept beside the project repo's other private state and written only when it
changes. A file that cannot be read or does not parse reads as though it were
absent, is said so, and is written again by the next full update. A run narrowed
by `--role` or `--repo` records nothing.

A newly cloned repo is *born* on the declared branch, positioned at the lock
revision rather than at the remote tip — so bringing up a weave from a lock that
is behind its remote leaves every member attached, not detached.

At the primary, alignment is a *local* operation: nothing of the member's own
history is fetched over the network for a clone that is already present (its
submodules are another matter; see below). A locked revision no ref in that
clone reaches leaves the member where it is, reported as `pin` `unreachable`;
run `rwv fetch` and rerun, or pin a reachable revision with `rwv member pin`
(see the reconcile-repos how-to). The run aligns the other members and exits 3.

### Submodules

For every member it clones or finds present, `update` gives the canonical clone
what the member's checkouts record for their submodules, from upstream: a
submodule whose directory in the canonical clone is empty is checked out there,
nested ones included, and a commit a checkout records that the canonical clone's
copy lacks is fetched into that copy without moving its checkout. A member whose
manifest entry says `recurse-submodules = false` is left alone: a submodule
somebody filled there stays where it is when a verb moves the member to another
commit, and you move it yourself (git: `git submodule update`, in the member). So is
a submodule git's `submodule.<name>.update = none` declines. A submodule that
cannot be fetched is a warning. One that stays where it stands, because a person is at
work in it or the move would leave commits without a name, is named, and the run exits 3.

Run in a workweave, `update` also checks out the empty submodules of the
workweave's members from the canonical clone's copies, after fetching into them
the commits the workweave's checkouts record. This is the repair `rwv doctor`
names for `uninitialized-submodule` / `unfetched`, run in that workweave.

## `rwv update --remote`

For each repo in the active project's manifest it runs the pruning fetch of the
repo's object store (the one `rwv fetch` runs, under the store's fetch claim, but
leaving the repo's tags as they are), resolves the manifest's `branch` on the remote, advances the
checkout onto it, moves the member's submodules to the commits it records, and then
records the new tips in `rwv.lock`. A submodule with an ignored file in the way, or one
that holds edits, new files or commits of its own, is left where it stands, with a
warning; its member advances all the same, and the lock records the member's new tip.

An uncommitted change in a member stays as it is and out of the lock, which records the
commit the member is at. Every member is asked before one moves: one with a change, a
new file or an ignored file where the move would write is left where it stands with its
pin as it was, and named with what is in its way. Where `--merge-upstream` would merge,
any uncommitted change is in the way. The other members move, the lock is written, and
the run exits 3; once nothing is in the way, the same command takes the member along.
Files that a move of the branch from another checkout left behind are brought along
first; where one of them was edited too, the run refuses before any member moves.

### What the lock records

The lock records the members the run advanced (every member, or those `--role`
and `--repo` select) and leaves every other pin as it was. A member with no pin
takes its upstream's tip as its first pin. The pin a member would take is its
branch's own tip where the branch holds its upstream's tip already or
`--merge-upstream` merges the two, else the upstream's tip. One that does not
descend from the pin the lock holds, or a pin no ref here reaches, would move the
pin backward: the run refuses (`pin` `backwards`) once every member is fetched
and before any moves, whatever `--repo` names, since only a verb that names the
member moves a pin backward: `rwv member pin`, which the refusal prints where it
would succeed, or `--reset-to-upstream <repo>` for the member it names, reported
as `re-pinned <old> to <new>, by name`. A declared branch
that exists nowhere after the fetch, locally or on a remote, refuses at the
same point as `name` `no-such-branch`, the judgment `rwv lock --commit` makes. A member not where
the checked-out branch's record puts it keeps its pin, reported on the
`alignment` axis. A detached workspace or project repo refuses.

### What "advance" does to the checkout's branch

`update --remote` **fast-forwards the branch the checkout is on**; it does not
check out the tip by revision. Which branch it is willing to move depends on
where you are:

- **In the canonical clone**, it moves only the local counterpart of the branch
  the manifest's `branch` declares. On any other branch — an operator's personal
  branch — it names both refs and refuses, rather than relocating a bookmark it
  cannot relate to the tracking declaration.
- **On a feature branch**, an `owned` or `fork` member advances its feature
  branch from that branch's own upstream, the same-named branch on a remote,
  never from its declared branch: taking the target's work in is `rwv sync`'s.
  A feature branch with no upstream has nothing to take in; one that takes in
  from a branch of another name refuses as `push-branch` `foreign upstream`. A
  `dependency` or `reference` member advances on its declared branch; where that
  branch is checked out in another workspace it advances detached to the
  upstream's tip, moving no branch, and the lock records that tip.
- **Inside a workweave**, a member that follows its declared branch moves that
  workweave's own branch. When the tip is not a fast-forward of it,
  `update --remote` points at `rwv sync` — the verb that reconciles a workweave
  with its parent — rather than at a flag.

A branch that holds its upstream's tip already, or is ahead of it, has nothing to
take in. One that has diverged refuses as `push-branch` `diverged`, with nothing
changed, naming the two ways through: `--merge-upstream` merges it with its
upstream (first parent the upstream; a branch no checkout has attached merges as
refs, and a conflict there is refused), and
`--reset-to-upstream <repo>` moves it to its upstream after keeping the tip it
leaves in a restore point, refusing where the upstream is gone or a record lands into
the branch. Where that branch is checked out nowhere and holds its upstream's tip, by
the merge, the reset or already, the lock records the branch's tip, and a checkout
detached at a commit that tip holds, or at the tip the reset left, moves to it, still
detached. A checkout attached to another branch refuses before anything moves, as
`alignment` `on branch`, naming `rwv update`, which returns it to the expected branch.
For a feature's `owned` or `fork` member, `--merge-upstream` first applies the lineage
rule: an upstream that lacks the base the member's work is built on refuses as `pin`
`off lineage` before anything moves. Both run under an operation record: a conflict
stops with the conflict hint up to marking it resolved, `rwv update --remote --continue`
resumes, and `rwv abort` puts every repo and ref the operation moved back.

A repo whose HEAD is already detached stays detached at the new tip; no consent
is needed, because there is no branch to abandon. It refuses while the repo is
stopped mid-rebase, mid-merge or mid-bisect — a detached HEAD cannot say which of
those it is, and only one of them is rwv's to move.

With `--commit`, uncommitted changes to tracked files of the project repo
outside `rwv.toml`, `rwv.lock` and the integration files the run regenerates
stay out of the commit and as they are, recorded for the next commit or not, named in one line.

## Invocation

```
rwv update [--project <name>] [--role <role>]...
           [--repo <selector>]... [-j <n>] [--json] [--no-materialize]
rwv update --remote [--commit [-m <MSG>]]
           [--merge-upstream] [--reset-to-upstream <repo>[:<branch>]]...
           [--project <name>] [--role <role>]... [--repo <selector>]...
           [-j <n>] [--json] [--no-materialize]
rwv update --remote --continue
```

- `--remote` — advance each repo to its branch HEAD on the remote and
  record the advanced tips in the lock, instead of aligning to the lock.
- `--merge-upstream` — with `--remote`: merge each acted-on member branch that
  has diverged from its upstream. A member branch that a commit of the project
  branch's unpushed range declares, which `push` publishes, is merged too when
  named `--repo <repo>:<branch>`, as refs, where it is checked out nowhere; the
  lock records nothing of it. A
  path the member declares derived (`<path> merge=rwv-ours`) that both sides
  changed takes the upstream's version, as a rebase onto the upstream would.
- `--reset-to-upstream <repo>` — with `--remote`: move the branch this
  workspace expects for that member to its upstream, keeping the tip it leaves
  in a restore point. `<repo>:<branch>` moves that one other branch instead,
  which a commit of the project branch's unpushed range declares and no
  checkout holds, as refs. The bare form moves no other branch. Repeat per
  repo.
- `--continue` — with `--remote`: resume the update a conflict stopped.
- `--allow-conflict-markers <path>` — with `--continue`: accept the
  conflict-marker lines a file marked resolved holds in this path of a repo, as
  a file that holds such lines on purpose does. Repeat per path. Without it, a
  file marked resolved that still holds a marker refuses the resume.
- `--abandon-interrupted` — with `--continue`: end each write the operation
  began that a kill or a failed step cut short and that can no longer be
  finished, because the checkout moved since. The checkout is left as it
  stands, what the write held is kept as a restore point (`rwv restore-point
  list`), and the operation goes on.
- `--commit` — with `--remote`: commit the new `rwv.lock` in the project repo,
  together with the integration files regenerated against the new tips and with
  `rwv.toml` when it has uncommitted changes, under an auto-generated message
  listing which repos advanced (and naming `rwv.toml` when it is in the
  commit). Uncommitted changes outside that set stay out of the commit and as
  they are, named in one line.
- `-m, --message <MSG>` — the commit message for `--commit`, in place of the
  generated one. Without `--commit` it is a usage error (exit 2).
- `--role <role>` / `--repo <selector>` — limit the update to a subset of the
  manifest. Repeat for union. Bare strings match exactly; `re:<pat>` is regex;
  `glob:<pat>` is glob.
- `--project <name>` — operate on this project instead of the active project.
  Does not change `.rwv-active`. A member `<name>` shares with the active
  project that is not aligned for `<name>` refuses the run.
- `--json` emits machine-readable output (see Output below).
- `-j N` runs per-repo work in parallel. Default: `min(nproc, 8)`.
- `--no-materialize` — skip the integration install hooks (`npm install`,
  `uv sync`, `cargo fetch`, …) of the activation a plain update performs when it
  selects the weave's only project, or of the regeneration `--remote` runs at
  primary; `rwv materialize` runs them later. Inside a workweave the
  regeneration's hooks are skipped either way.

Run `rwv update --help` for the full clap surface.

## Output

### `rwv update`

Default text output is one line per repo on the standard text channel. Lines
report whether each repo was cloned fresh or moved: `moved from <branch>` for a
clone taken off a branch nothing declares, and the fact `checkout: <branch> is
checked out in <path>` for a member left detached at its pin. A repo it left
where it is gets its `alignment` state, the commits that moving it would leave,
and the choices; a pin that is missing or that no ref reaches is reported as
`pin` `none` or `unreachable`. Errors (including per-repo failures) are printed
to stderr. A final summary line reports how many repos are ready.

Under `--json`, `update` emits a single JSON envelope after all repos finish,
whatever `-j` is:

```
{
  "$schema": "<url>",
  "outcomes": [ { "path": "...", ... }, ... ],
  "judged": [ { "path": "...", "axis": "alignment", "state": "...", ... }, ... ],
  "placements": [ { "path": "...", "absolute_path": "...", "files": { ... } }, ... ],
  "skipped": [ { "effect": "install-hooks", "reason": "no-materialize", "remedy": "rwv materialize" }, ... ]
}
```

`outcomes` lists the repos sorted by repo path, however the workers finished.
Each record has the shape: `path` (manifest-relative), `absolute_path` (on-disk),
`status` (`ok` / `failed`), `message` (human-readable detail; absent
for `ok`, present for `failed`), and, on a `failed` record whose
cause is a refusal, `refusal`: its token, which `rwv explain <token>` resolves.
A repo that moved off a branch nothing declares carries `moved_from`, and one
carrying a fact carries `facts`. `judged` lists the repos left where they were,
each with its `axis`, `state`, `facts` and `choices`, empty when it left none.
In text mode the same token follows the repo's error line as `rwv explain
<token>`.

File counts are never on an outcome. Each checkout whose files the update placed
gets a placement record: `path`, `absolute_path` (the checkout the files are in),
and `files` (`reflinked`, `hardlinked`, `written`). A clone the update realigned
gets one, and so, from a workweave, does each worktree the update creates there
for a member the workweave lacks, under the workweave's path. The envelope lists
them under `placements`, empty when nothing was placed.

An update that does not activate a project, or activates one without running its
hooks, says so in one line naming the command that does it:

- an update that activates nothing but created or moved a checkout (at primary a
  member clone; in a workweave a member worktree it created): `[skipped] core:
  the install hooks did not run (project `<project>` is the one presented here,
  and aligning its members runs none); `rwv materialize` runs them` — or, for a project the
  weave root does not present, `(`<project>` is not the project this weave root
  presents); `rwv activate <project>` runs them`. An update that changed no
  checkout says nothing;
- an activation run with `--no-materialize`: `[skipped] core: the install hooks
  did not run (--no-materialize); `rwv materialize` runs them`;
- a hook whose tool is not on `PATH`: its `tool-missing` warning.

The envelope records the same facts in `skipped`. Each record carries `effect`
(`install-hooks`, `integration-files`, `weave-root-links` or `activation`),
`integration` (present only when one integration's part was skipped), `reason`
(`no-materialize`, `inside-workweave` or `narrowed`, or an object naming what it
concerns: `{"tool-missing": {"tool": …}}`, `{"not-presented": {"project": …}}`,
`{"project-already-active": {"project": …}}`) and `remedy`, the command that
performs the effect.

Schema:

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.4/docs/reference/schemas/update.json (`rwv explain update --schema` prints it in full)

### `rwv update --remote`

Default text output: a fetch-progress line per repo (prefixed with `[<repo>]`
under `-j > 1`), followed by a summary line of the form `rwv update --remote:
advanced N repo(s)` — `N` counts the repos whose SHA actually changed, not the
repos the run visited. The lock write emits `Wrote <path>` on stderr, and a
line `pinned at <commit>; it had no pin` for each member that took a first
pin. Unchanged entries are not individually reported.

A pin a person set stays where it is, as `rwv explain lock` says, unless
`--reset-to-upstream` names its member: the run names it with the line that
lets it follow the checkout again, and the envelope lists it in `left_pins`,
with its `path`, its `pin`, and in `unknown` why nobody can say who set it.

An unfiltered `--remote` also re-authors the enabled integrations' managed
content against the advanced tree, and then reports any **member
incompatibility** the advance exposed — a `[warning: member-incompatibility]
<integration>: …` line on stderr, naming the value and its two
remedies. Advancing members can raise what they require above a value rwv seeded
once and stepped back from (a go.work go directive below the members' `go.mod`),
and `update --remote` is where you are standing when that happens. It is a
report and nothing more: the advance is valid, the lock is written, and the exit
code is unaffected. `rwv doctor` is the standing arm for the same finding; both
run the same predicate. Because it goes to stderr, `--json` stdout stays purely
structured and the envelope below is unchanged.

A side effect the run skipped is said on stderr, one line each, naming the
command that performs it, and nothing is said when it skipped none:

- narrowed by `--role` or `--repo`, it regenerates no integration files
  (`[skipped] core: the integration files were not regenerated (the update was
  narrowed by --role or --repo); `rwv doctor --fix` regenerates them`) and runs
  no install hooks (the same line for hooks, naming `rwv materialize`);
- with `--no-materialize`, or inside a workweave, it runs no install hooks
  (`[skipped] core: the install hooks did not run (--no-materialize); `rwv
  materialize` runs them`, or `(an authoring verb runs none inside a
  workweave)`);
- a hook whose tool is not on `PATH` is skipped with a `tool-missing` warning.

The envelope records the same facts in `skipped`.

Under `--json`, output is the envelope, whatever `-j` is:

```
{
  "$schema": "<url>",
  "repos": [ { "path": "...", "kind": "updated", ... }, ... ],
  "placements": [ { "path": "...", "absolute_path": "...", "files": { ... } }, ... ],
  "skipped": [ { "effect": "install-hooks", "reason": "no-materialize", "remedy": "rwv materialize" }, ... ]
}
```

`repos` lists the repos sorted by repo path, however the workers finished. Each
record carries:
- `path` — manifest-relative repo path.
- `absolute_path` — fully resolved on-disk path.
- `branch` — branch name from the manifest `branch` field.
- `kind` — `updated` (old_sha ≠ new_sha), `up-to-date` (already at HEAD), or
  `failed` (not advanced). Where the run exits 3, each `failed` repo was left for what
  is in its way, and the lock holds the pins of the others.
- `old_sha` — SHA before the advance (omitted if unreadable).
- `new_sha` — SHA after the advance (omitted when `kind = failed`).
- `error` — why it was not advanced, for a person to read (only when `kind = failed`).

File counts are never on a record. Each checkout whose files the advance
rewrote gets a placement record: `path`, `absolute_path`, and `files`
(`reflinked`, `hardlinked`, `written`). The envelope lists them under
`placements`, empty when nothing was placed. Each record in `skipped` carries the
fields described above.

Schema:

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.4/docs/reference/schemas/update-remote.json (`rwv explain update --schema` prints it in full)

## Exit codes

- `0` — every repo was aligned (or, with `--remote`, advanced and the lock
  written), or no changes were needed.
- `3` — a member was left where it is, and the other members are aligned: for an edit
  or a new file in its way, for commits no other ref has, for an operation stopped in
  it, for a clone or a pin its remote did not give, or for a submodule or a
  `post-checkout` hook that did not go along. It is listed in `judged`, or as `failed` in
  `outcomes` with why. In a workweave, also where a
  member stays without its checkout, because a link, a full clone or a checkout of
  another clone stands in its place, or its clone's record of a deleted one is locked,
  holds a stopped operation or does not read; the output says what ends that. With `--remote`: the lock
  is written, and a member was left where it stands for what is in its way, or a pin
  a person set was left at another commit than its checkout's.
- `1` — nothing moved: the workspace could not be resolved, `rwv.toml` or `rwv.lock`
  does not parse, the project folder is no repository, or the project's checkout can't
  be aligned. With `--remote`, also where one or more repos failed: the lock is then not
  written, and under `--json` the envelope is emitted before exit.

## Examples

Bring up the members of the active project at the commits its lock pins:

```
rwv update
```

The same for a named project, leaving `.rwv-active` as it is:

```
rwv update --project web-app
```

Advance the lock to the latest upstream tips:

```
rwv update --remote
```

Advance one repo and commit the new lock:

```
rwv update --remote --repo github/acme/server --commit
```

## Common errors

- *no repoweave workspace found above …* — `rwv update` requires an existing
  workspace; either `cd` into one or run `rwv clone <source>` to bring up a new
  project.
- *no active project* — the weave holds zero or several projects and none is
  active; pass `--project <name>` or run `rwv activate <name>`.
- *alignment on branch with stray commits* — the checkout is on a branch the
  workspace does not expect and holds commits no other ref reaches, nor a copy
  on the expected branch that records it copies them (git: `cherry-pick -x`).
  `update` leaves it; keep the commits on a branch or copy them onto the
  expected one, as the choices print, and re-run.
- *edits mid-operation* — a repo is stopped mid-rebase, mid-merge, mid-cherry-pick
  or mid-bisect. Finish or abort that operation and re-run; rwv will not move a
  HEAD that is carrying an in-flight operation's state.
- *pin unreachable* — the clone is present but its object store does not have
  the locked revision, and a present clone is aligned without a network fetch.
  Run `rwv fetch`, or re-lock to a reachable revision.
- *clone missing on disk* (with `--remote`) — a manifest entry references a repo
  that isn't cloned on disk; run `rwv update` to re-materialize missing manifest
  members, then re-run `rwv update --remote`.
- *could not resolve branch on the remote* (with `--remote`) — the branch named
  in the manifest's `branch` field doesn't exist on the upstream remote; verify
  the branch name and remote configuration.
- *fetch failed* (with `--remote`) — network error or remote authentication
  problem; inspect the git output for details.
- *lock not written* (with `--remote`) — reported when one or more repos fail to
  advance; the lock is left unchanged so a partial update never lands.
- *target unrecorded* — the checked-out branch of the project repo has no record
  of how it is used, so this verb, which aligns members (with `--remote`, and locks), refuses before changing
  anything. The record may be published but not yet fetched (`rwv fetch`);
  otherwise say how the branch is used with `rwv branch set-mode`.
