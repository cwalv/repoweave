# Verb vs. composition

When does an rwv verb earn its place in the CLI, and when does the same
operation belong as a one-liner composed from `rwv status --json`, `jq`,
and the existing per-repo tooling?

rwv's design pressure pushes verbs in two directions at once: more
verbs make common workflows shorter, but they also turn rwv into a
least-common-denominator wrapper around git, where every cross-repo
gesture is encoded twice (once in rwv and once in the shell people
already know). This page states the principle that decides,
and walks it through every verb that exists and the verbs that fail it.

The sibling joint [verb-vs-vocabulary](./verb-vs-vocabulary.md) covers
what to *name* a verb once the gate is cleared.

## The principle

> A verb earns its keep when it encodes coordination the manifest
> knows and the VCS doesn't — per-repo policy from role, cross-repo
> dependency ordering, or rwv-owned state mutation. "Fewer characters
> for the same composition" doesn't count.

Three categories qualify:

1. **Per-repo policy from role.** The manifest assigns each repo a
   role (`owned`, `fork`, `dependency`, `reference`). A
   verb's behavior depends on role-specific policy that the VCS
   doesn't know about — e.g. "exclude dependency and reference repos
   from the default push scope because they are not operator-writable."
2. **Cross-repo dependency ordering.** The verb must do work in repo A
   before doing it in repo B because A's state is a precondition for
   the eventual recorded state. The lock-as-precondition relationship
   between member repos and the project repo is the canonical
   example.
3. **rwv-owned state mutation.** The operation must read or write
   files rwv owns: `rwv.toml`, `rwv.lock`, `.rwv-active`,
   `.rwv-workweave`, ecosystem workspace files, etc. The VCS doesn't
   know about these files, so composition can't get them right.

The negative side of the principle is just as important: *if all a
proposed verb does is wrap a shell pipeline that already exists, it
fails the gate*. `gita`-style "run this command across all my repos" is
unix composition; it doesn't need to be a verb in rwv.

## Why this matters

Two failure modes the principle prevents:

- **rwv as a git wrapper.** If every verb that takes more keystrokes
  in git than in rwv gets added, rwv becomes a least-common-denominator
  wrapper. The cost is enormous and recurring: every git flag has to
  be re-exposed; every git surprise has to be re-documented; the
  verb's behavior drifts from git's as git evolves.
- **rwv as a runner.** If "run any command across repos" is a verb,
  rwv has volunteered to be a process manager. The shell already does
  this well; `jq` + `xargs` + `parallel` already exist. The cost of
  being a runner is the cost of competing with tools that have
  existed for forty years.

The principle is also asymmetric in a useful way: it favors *removing*
verbs that don't pass the gate. Verb removal is rare, but the
principle gives reviewers a clear test to apply when a verb's value
shrinks (e.g., when a composition recipe gets cleaner upstream).

## Walking the existing verbs

### `rwv clone`

Clones the project repo from a source, reads its `rwv.lock`, and clones
every member at the recorded SHA.

- *Per-repo policy from role?* Yes — role determines which repos are
  cloned (`--role` selects members by role, and `--repo` names them), and
  the manifest knows which SHA each one targets.
- *Cross-repo dependency ordering?* The project repo must come first
  to read the manifest and the lock; member repos follow.
- *rwv-owned state?* The lock is read; `.rwv-active` and the weave-root
  links are written.

Pass. The "clone all my repos" composition has to spell each URL and cannot
read the lock-target SHA for each repo.

### `rwv fetch`

Pruning fetch of every remote of the project repo and of each member on
disk. It moves no local branch, checkout or lock.

- *Per-repo policy from role?* The manifest decides which repos are
  fetched, and `--role` and `--repo` narrow them.
- *Cross-repo dependency ordering?* No — each repo's fetch is independent;
  fetches into one object store run one at a time.
- *rwv-owned state?* A remote-tracking branch the remote rewrote keeps its
  old tip as a `superseded` restore point.

Pass. The "fetch all my repos" composition exists (`rwv status --json
| jq -r '.repos[].absolute_path' | xargs ...`) but has to spell the remote name
itself, serialize fetches into a shared object store, and keep the old tip of
a rewritten branch.

### `rwv update`

Clones the members missing on disk and aligns each present member to the
commit `rwv.lock` pins for it. It never advances a pin and never writes the
lock.

- *Per-repo policy from role?* The `--role` and `--repo` selectors narrow
  which repos are aligned.
- *Cross-repo ordering?* The project repo's lock is read first; the member
  repos follow.
- *rwv-owned state?* The lock is read, and each repo's recorded SHA is the
  target.

Pass. Composition cannot read the lock-target SHA for each repo.

### `rwv update --remote`

Advances each member repo to its branch HEAD and re-snapshots the
lock.

- *Per-repo policy from role?* No — the remote is the backend's to
  name, and it names one for every repo.
- *Cross-repo ordering?* The member repos must advance before the
  lock is regenerated; the lock generation is the verb's whole point.
- *rwv-owned state?* The lock is written.

Pass.

### `rwv pull`

Fetches, fast-forwards the project branch to its upstream, then runs
`rwv update`.

- *Per-repo policy from role?* No — it takes in one repo, the project
  repo, and the update step takes the `--role` and `--repo` selectors.
- *Cross-repo ordering?* Yes — the project repo must come first, because
  the lock and manifest it brings decide where each member goes.
- *rwv-owned state?* The pulled `rwv.lock` and `rwv.toml` are rwv-owned
  state; the verb reports the members the lock re-pinned and the entries the
  manifest added, removed or changed.

Pass. `git pull` in the project repo takes in the files, but the members stay
where they were until someone aligns them to the new lock.

### `rwv lock`

Snapshots manifest tips into `rwv.lock`. No network.

- *rwv-owned state?* The lock *is* the entire output.

Pass. Composition cannot construct the lock without re-implementing
the snapshot logic and lock format.

### `rwv push`

Pushes each member repo in the default scope (owned + fork), then the
weave branch's record, then the project repo last; refuses on lock
mismatch.

- *Per-repo policy from role?* Yes — `dependency` and `reference` repos
  are excluded from the default push scope: they return 403 against
  upstreams the operator doesn't own. Fork repos
  push just like owned repos; both publish to each branch's push target.
- *Cross-repo ordering?* Yes — project repo last. The committed lock
  must never reference unpushed manifest SHAs (otherwise
  collaborators' `rwv clone` hits "object missing" against
  pinned-but-unpublished commits).
- *rwv-owned state?* The lock is read as a precondition (a member's
  branch must reach its pinned SHA, else refuse) and never written; the
  branch's record is rwv-owned state that travels with the branch.

Strong pass. All three criteria fire. See
[verb-vs-vocabulary](./verb-vs-vocabulary.md) for why this is `push`
and not `publish`.

### `rwv sync` / `rwv land`

A direction-explicit pair. `rwv sync` takes the target's new work into a
feature (or merges another weave branch in with `--from`): members first,
each from the branch it lands on, then the project branch, then the relock.
`rwv land` composes CWD's committed state in its own workspace, members
first and then the project commit with the relock, and then fast-forwards the
target and each receiving branch to exactly that.
See [sync-semantics](./sync-semantics.md).

- *Per-repo policy from role?* Yes — member repos and project repo
  follow different treatment under the same `history` setting (the
  project branch's lock is recorded by the relock from what the members
  became; member repos have no lock).
- *Cross-repo ordering?* Yes — every member must have taken in before
  the lock can record its new tip, and in `land` every member is composed
  before the project commit can capture the resulting tips in the relock.
- *rwv-owned state?* The lock is the principal output of the relock.

Strong pass. See [verb-vs-vocabulary](./verb-vs-vocabulary.md) for why
these are `sync`/`land` and not `pull`/`push`.

### `rwv activate` and `rwv materialize`

`rwv activate <project>` switches the active project in the primary weave
(writing `.rwv-active`), verifies integration files in `projects/<project>/`,
surfaces symlinks at the weave root, and runs integration install hooks
(`--no-materialize` skips hooks). `rwv materialize` runs integration install
hooks, cleans up disabled-integration artifacts, and settles drifted attested
generated files (`.rwv-owned-digests`) inside any workspace without switching
projects.

- *rwv-owned state?* `.rwv-active`, weave-root symlinks, `.rwv-owned-digests`,
  and attested generated files.

Pass.

### `rwv init`

Creates a project: the project repo at `projects/<name>/`, its skeleton
`rwv.toml` recording `history`, the lock merge driver's attribute line, and
its first commit; `--adopt-project-repo` makes an existing repository there
the project.

- *rwv-owned state?* `rwv.toml`, `rwv.lock`, `.rwv-active` and the
  weave-root links are written.

Pass. `git init` makes the repository; nothing in the VCS knows the manifest
shape, the driver line or the record of the branch.

### `rwv status` and `rwv log`

`rwv status` shows each repo's branch, tip and relation to its pin, with what
stands apart below the table; `rwv log` shows each repo's log, or with
`--against <W>` the commits beyond what a weave branch pins.

- *Per-repo policy from role?* Yes — the push and pin judgments differ by
  role, and `--role` narrows.
- *rwv-owned state?* The lock, the branch records and the workspace state are
  read; each line is judged against them.

Pass. `git status` per repo reports each checkout; it cannot say where a
member stands against the pin the lock records, or what a weave branch lacks.

### `rwv workweave create`, `rwv workweave delete` and `rwv workweave list`

Create a workweave: a second workspace of the project, each member a linked
checkout of the primary's clone, on a weave branch, with a record of where it
lands; delete one, keeping what has not landed; list them.

- *Per-repo policy from role?* Yes — `reference` members share files
  read-only, and which branch each member takes comes from its entry.
- *Cross-repo ordering?* Yes — the project repo's branch and record before
  the members it aligns.
- *rwv-owned state?* The workweave index, the marker and the record of the
  branch are written.

Pass. `git worktree add` in every repo makes the checkouts and nothing that
ties them together.

### `rwv workweave set-default-create-basedir`, `rwv workweave set-link`, `rwv workweave set-copy` and `rwv workweave set-disposable`

Write where new workweaves go, the `[workweave]` lists of gitignored
paths a new workweave links or copies from its source, and what deleting a
workweave may remove from its root without asking.

- *rwv-owned state?* The workweave index and `rwv.toml` are written.

Pass: every change to `rwv.toml` has a verb, so a hand edit is never the
only way to reach a state.

### `rwv branch create`, `rwv branch set-mode`, `rwv branch set-history`, `rwv branch list`, `rwv branch rename` and `rwv branch delete`

Weave branches: the project branch and the members' branches of the same
name, with a record of how the branch is used (`feature` onto a target, or
`declared`) and how it takes in work (`history`).

- *Cross-repo ordering?* Yes — a rename or a delete acts on every repo
  holding the branch, judged before anything moves.
- *rwv-owned state?* The branch record is rwv's; `delete` judges what has
  landed against it.

Pass. `git branch` per repo cannot keep the members' branches and the record
one unit.

### `rwv switch`

Puts the project repo on a weave branch, or detaches it at a revision, and
aligns every member to it.

- *Cross-repo ordering?* Yes — the project branch first, since its lock and
  manifest decide where each member goes.
- *rwv-owned state?* The record and the workspace state are read and written.

Pass.

### `rwv cherry-pick`

Ports one project commit onto the checked-out feature, in each repo it
moves, and relocks.

- *Cross-repo ordering?* Yes — the members the commit moved, then the
  project commit with the relock.
- *rwv-owned state?* The lock is written; the operation is resumable and
  abortable through its record.

Pass. `git cherry-pick` of the project commit carries a lock that pins
commits the members do not hold.

### `rwv abort`

Rolls the operation in progress back in every workspace it touched, keeping
what it discards as restore points.

- *Cross-repo ordering?* Yes — every repo the operation moved, from its
  starting states.
- *rwv-owned state?* The operation record and the starting states are rwv's.

Strong pass: no composition knows which repos an rwv operation moved.

### `rwv restore-point list`, `rwv restore-point show`, `rwv restore-point restore`, `rwv restore-point drop` and `rwv restore-point prune`

The restore points rwv keeps before any step that would leave a commit or an edit
unpreserved: list, show what one holds against the checkout, put versions
back (keeping what stands first), drop one, prune the redundant ones.

- *rwv-owned state?* The restore points are rwv's refs and records; a drop is
  refused while a stopped operation names the restore point.

Pass. The VCS can show a ref, but not which restore point an operation needs, and
`restore` keeps what stands before writing.

### `rwv undo`

Takes a finished verb back in every repo and file it changed, from its entry in
the operation log, or refuses and moves none.

- *Cross-repo ordering?* Yes: every repo the verb moved goes back, or none does.
- *rwv-owned state?* The operation log is rwv's, and so are the branch records
  and workspace states that go back with the branches.

Strong pass: the VCS can move one branch back, and nothing outside the log knows
which branches of which repos one rwv verb moved.

### `rwv adopt`

Moves projects of another weave, with their clones, into this one, and
re-points their workweaves at it.

- *Per-repo policy from role?* Yes — a member this weave already holds a
  clone of keeps that clone, and the incoming one is removed only when it
  holds nothing the kept one lacks.
- *Cross-repo ordering?* Yes — the clones, then the project repo, then the
  workweaves' pointers and both weaves' roots, put back in the reverse order
  by `rwv abort`.
- *rwv-owned state?* The markers, the workweave index, the branch records
  and both weaves' selections are rewritten.

Strong pass. `mv` of the directories leaves every workweave's checkouts
linked to clones that are gone.

### `rwv leave`

Takes rwv, and jj, out of repositories and keeps all work that stands there.

- *Per-repo policy from role?* No — each repository named is left alike.
- *Cross-repo ordering?* Yes — every repository is judged, and then holds its
  own commits on branches, before the first `.jj` of any is removed.
- *rwv-owned state?* rwv's log of operations and its refs go, and what only
  they held becomes a restore point.

Pass. `rm -rf .jj` in each checkout loses the commits that only jj lists, and
leaves a checkout whose branch jj moved from another one with its old files.

### `rwv doctor`

Reports what departs from the conventions and the records across the weave;
`--fix` repairs what it can without losing work.

- *Per-repo policy from role?* Yes — role decides which findings apply.
- *rwv-owned state?* Every record, marker, ledger and generated file is read;
  `--fix` writes them.

Pass.

### `rwv member add`, `rwv member remove`, `rwv member move`, `rwv member place`, `rwv member set-role`, `rwv member set-branch`, `rwv member split-branch`, `rwv member set-url`, `rwv member set-recurse-submodules` and `rwv member pin`

Change which repos the project lists, or how it lists one, and commit the
change with what it regenerates.

- *Per-repo policy from role?* Yes — role decides placement, sharing and the
  push scope these entries feed.
- *Cross-repo ordering?* Yes — `member move` changes two project repos as
  one operation, the destination's first.
- *rwv-owned state?* `rwv.toml`, `rwv.lock` and the integrations' generated
  files are written.

Pass: these are the verbs for every change to a member's entry.
`rwv member split-branch` passes on the second criterion as much as the
third: where the shared branch goes back to is read from every live weave
branch's lock, which no single repo's VCS knows.

### `rwv integration set-enabled`, `rwv integration set` and `rwv integration swap`

Write an integration's table in `rwv.toml` and commit it with the files the
integration authors or strips.

- *rwv-owned state?* `rwv.toml` and the generated files.

Pass. `rwv integration swap <from> <to>` composes from `set-enabled <from>
false` then `set-enabled <to> true`, and earns its place by being one commit.
Two commits would leave one between them with neither rival on: its strip
deletes the lock and the files the first authored, which the next commit
regenerates. A landing or a cherry-pick can carry that commit alone, and a
reviewer reads the delete as a real change. The swap carries both sides at
once.

### `rwv prime`, `rwv explain`, `rwv resolve` and `rwv completions`

Read-only helpers: workspace context for an agent's prompt, a verb's or a
token's reference bundle, the weave root's path, and shell completions.

- *rwv-owned state?* `prime` and `resolve` read the markers and records;
  `explain` serves the bundles built from rwv's own tables; `completions`
  renders the command tree.

Pass. None is a wrapper: each reads what only rwv knows.

### `rwv setup claude`

Installs, or with `--uninstall` removes, the agent hooks that run
`rwv prime` and `rwv workweave --hook-mode`.

- *rwv-owned state?* The hook entries it owns in the agent's settings.

Pass, narrowly: the entries call rwv's own verbs, and their shape is
rwv's to keep in step with those verbs.

## Verbs that fail the gate

### "Run this command across repos"

Recurring proposal in some form (`rwv each`, `rwv run`, `rwv exec`).
Intent: take a shell command, run it in every member repo,
collect output.

- *Per-repo policy from role?* No — the command is opaque.
- *Cross-repo ordering?* No — typically per-repo independent.
- *rwv-owned state?* No.

Three nos. This is exactly the failure mode the principle is built
to prevent. The composition shape (`rwv status --json | jq -r
'.repos[].absolute_path' | xargs -I{} bash -c '...'`) is well-developed
elsewhere; `gita super owned <cmd>` (backed by the generated `gita/repos.csv`
and `gita/groups.csv` files) is the showcase integration for
users who want the summary sugar. None of it needs to live in rwv
core.

**Verdict:** firmly fails the gate. Document in the
"run-a-command-across-repos" how-to and call out `gita` as the
opt-in summary sugar.

**The third answer.** Besides core verb and shell composition, the gate has a
third outcome for this class of operation: a plugin. `rwv-each`, a plugin that
ships with `rwv` in every release channel, is invoked as `rwv each <cmd>` and
receives the resolved workspace context through the environment envelope like
any other plugin — so the invocation is exactly as ergonomic as a core verb,
without the maintenance cost of living in core. Shipping it with `rwv` changes
how it is delivered, not where the operation lives. This is where packaged
compositions have a home. "Run a command across repos" still firmly fails the
gate; the refusal points somewhere: the plugin space, and the
how-to at [run-a-command-across-repos](../../how-to/run-a-command-across-repos.md).

### Rejected

Each of these fails the gate and is answered in plugin space or by
composition, never by a core verb: `rwv each` (the bundled plugin),
`rwv run`, `rwv exec`, `rwv revert`, `rwv fmt` and `rwv grep`.

### Redirected spellings

Some words are typed expecting a verb that exists under another name. Each
is refused as an unknown verb with a pointer to the verb that does the job:
`rwv publish` names `rwv push`, `rwv project` names `rwv init`,
`rwv clone --init-manifest` and `rwv integration`, and `rwv record` names
`rwv lock --commit` and `rwv branch set-mode`. They are spellings, not
candidates: none is argued through the gate, because the verb it points to
already passed it.

## Composition is not a downgrade

It is tempting to read "this should be composition, not a verb" as a
silver-medal verdict. It isn't. The compositions rwv leans on —
`rwv status --json | jq ... | xargs/parallel` — are first-class
elements of the design. They:

- Read the same metadata `rwv` itself reads. A composition can't
  drift from rwv's notion of "which repos are in this project" because
  it asks rwv directly.
- Scale to any per-repo operation the user can express in shell. Far
  beyond what a finite verb set could cover.
- Stay fluent. `xargs -P 8` and GNU `parallel` already handle
  parallelism; rwv inherits that for free.

The status JSON envelope shape (`{"$schema": "...", "repos": [...]}`)
is intentionally designed for composition — every record carries
enough metadata to identify the repo, and the schema is committed at
`docs/reference/schemas/status.json` and embedded inside the
`rwv explain status` bundle. This is rwv as a *data source*,
not as a runner. `rwv each`, the plugin that answers "run this command across
repos", is documented in
[run a command across repos](../../how-to/run-a-command-across-repos.md).

## The test

A verb earns its place by passing the gate:

1. Does it encode **per-repo policy from role**?
2. Does it encode **cross-repo dependency ordering**?
3. Does it read or write **rwv-owned state**?

A new verb should pass *at least one*. "Shorter than the shell
equivalent" alone is not enough; "symmetry with an existing verb"
alone is not enough. If none of (1), (2), (3) fires, the right
artifact is a how-to with a composition recipe.

If the verb passes the gate, see
[verb-vs-vocabulary](./verb-vs-vocabulary.md) for the naming half.

## Related concepts

- [verb-vs-vocabulary](./verb-vs-vocabulary.md) — naming side of the
  same gate.
- [sync-semantics](./sync-semantics.md) — worked example of all three
  gate criteria firing simultaneously.
