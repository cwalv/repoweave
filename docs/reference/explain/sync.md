# rwv sync

## Purpose

Take new work into the checked-out weave branch. In a feature, `rwv sync` takes
in the branch the feature's record lands into (its target). On any weave branch,
`--from <branch>` merges that branch's history in instead. A declared branch has
no target: without `--from` it refuses as `target` `no target`.

To land this workspace's work in another workspace instead, use `rwv land`.

Every refusal is judged before anything moves, and all of them are reported
together. Then, under an op record:

1. **Members.** Each `owned` or `fork` member the target's lock pins takes in
   its merge source: the tip of the branch the member lands on — its branch
   named after the target when the target is itself a feature, else the branch
   the entries declare — read as the newer of that branch and its upstream, or
   the target's pin where that branch exists nowhere. Commits it holds beyond
   the target's pin are listed, since the landing will pin them.
   - A member with no new work **follows** its merge source: by fast-forward,
     or, where the merge source lacks the member's tip, by moving to it after a
     restore point.
   - A member holding new work — commits its merge source lacks — is
     integrated as the target's `history` setting says, read from the
     target's own `rwv.toml`: the member's entry, else the top level. Under
     `linear` and `ff-only` its work is rebased onto the merge source after a
     `rebased` restore point; under `merge` the merge source is merged in, the
     member's branch as first parent. A range holding a merge commit is never
     rebased, since the rebase would flatten it: under `linear` or `ff-only`
     it is integrated by a merge commit instead, reported `merged`. Where the
     target records no setting for the member, the sync refuses as `history`
     `unset` unless `--history` gives one for this run; a `--history` that
     differs from a recorded setting refuses as `history` `contradicted`, whether or
     not the sync needs the setting.
2. **The project branch** takes in the target's tip the same way, by the
   target's top-level `history`.
3. **The lock** is recorded and committed: each member's pin merged three ways
   against the merge base's lock, with every member the sync moved at its new
   tip.
4. **Alignment.** Members the new entries drop are pruned (a checkout goes
   with its ignored files, as when the VCS removes a working tree; one holding
   uncommitted changes or work no other clone reaches is left, reported), missing ones are
   cloned, and each member whose entry or pin the take-in changed, and each
   member the sync moved — `dependency` and `reference` members included — is
   aligned as `rwv update` aligns it, to the lock just committed. A member the
   take-in neither changed nor moved is left where it stands.

**The lineage rule.** A member holding new work, and one that would follow while
another weave branch lands into this one, moves only when the branch it lands
on contains its base: the newest commit of its first-parent chain that a lock in
the target's history pins. Where it does not, the branch was rewritten under the
member (amended, or rebased by a landing), and under `linear` or `ff-only` the
sync carries the member's own commits, those beyond the base, onto the branch's
tip instead: one journaled replay after a `rebased` restore point, its line
naming the base and how many commits it carries. Where this workspace recorded
taking in a commit for the member from its target, at its creation or its last
sync, and that commit is no longer on the target, that commit is the base. A
sync that would merge the member, or one that would follow while the branch has
dependents, refuses as `pin` `off lineage` instead, listing the base and the
branch, with the fact `patch-equivalent` where commits on that branch carry the
same changes. `rwv sync` contacts no remote: the
rule judges on the pins this clone holds, and after `rwv fetch` a pin published
on a branch or tag of a member's remotes is judged like any other. A pin this
clone lacks does not decide the base. Where a lock commit of the target's history that this
branch does not reach holds it (a lock written since the two branches parted),
the sync reports it once, as `history pin absent` (under `--json`,
`history-pin-absent` in `reports`), naming the pin and its lock commit; an
older one is not reported.

**Dependents.** A weave branch whose record lands into this one is a dependent.
A sync that merges rewrites nothing, so it leaves every dependent as it stands.
A sync that rebases this branch, or moves it onto a rewritten target, judges each
dependent before anything moves:

- one checked out in a workspace that records what it took in, with no
  operation standing there, is left where it stands, whatever it holds, and
  reported: `'<dep>' is left where it stands, at <workspace>`. Its own next
  `rwv sync` there carries its own commits onto this branch's new tip, and
  `rwv sync --recurse` here does that for every such workspace, depth first.
  Nothing in that workspace moves until then.
- one checked out nowhere is carried along: its commits beyond this branch's
  old tip are replayed onto the new one, its branch moving with this one's.
  One that holds work of its own and lacks this branch's tip cannot be carried
  and refuses as `target` `dependent lacks the tip`, offering to open it in a
  workweave. One with a commit that jj holds in conflict stays where it is,
  reported with the command that settles the commit, and the others go.
- one checked out where it cannot be left — outside a workspace, in a workspace
  where an operation stands, or in one that records no commit it took in for a
  repo the sync moves — refuses as `target` `dependent checked out elsewhere`,
  or `dependent lacks the tip` where it lacks it.
- one known here only as a remote's copy refuses as `target` `dependent on
  another machine`, unless this branch's tip already holds that copy: then it
  has landed, and is reported.

Each refusal prints its own choices, most of them run in the dependent's
workspace: its own `rwv sync`, landing it first, or freeing its checkout.
Where the sync takes in a branch other than its record's target (`--target
<T>`), each also offers `rwv sync --from <T>`, which merges `<T>` in and so
rewrites nothing. `--reset-to-target` of the project branch, which would leave
every dependent's work on commits this branch no longer holds, refuses as
`target` `dependents`.

**`--from <branch>`** merges the branch's history in for one run, whatever the
setting: each member that lacks the branch's pin merges it as a merge commit
with this branch's tip as first parent (a `--from` of the record's own target
may fast-forward instead), then the project branch takes the branch in, with the
relock. On a
declared branch, a member the named branch declares on another branch refuses
(`pin` `not on declared branch`) until that branch is declared here.

**`--reset-to-target <repo>`** moves the named repo's branch to its merge source
instead of integrating it, skipping the lineage rule and the push-branch
judgment for it: a member to the tip of the branch it lands on, `projects/<p>` to
the target's tip with the target's lock. The tip it leaves is kept as a restore point,
and the new work it drops is listed with the commands that copy it back or merge
it in. A member whose branch holds a commit a live lock pins, which the reset
would leave only the restore point reaching, refuses as `pin` `would be
unreachable`, listing the locks that pin it.

Before anything moves, `rwv sync` reads the checked-out branch's record,
with the records remotes' as last fetched merged in. A record that differs from
the one this workspace last saw, and that this workspace did not write, refuses
as `target` `record changed`, with the old and the new value, until `rwv update`
accepts it or, where the old target still has a record, `rwv branch set-mode`
restores the old value. A workspace that has stored no record for the branch
stores the one it reads, without a report.

`rwv sync` refuses as `op-in-progress` while another workspace that has the
branch it takes in checked out stands in an operation, naming that operation's
`--continue` and `rwv abort` there: a landing moves the project branch before
its members, so until it ends that branch is part rewritten. What a workspace
records it took in is only what it took from the branch its record lands it
into; a `--from` for one run records nothing.

**A `--target <b>` for one run** records, apart from that record, each repo's
commit it took in of `<b>`. It is kept with the project clone, so it outlives
the workspaces of both branches, and a landing of `<b>` records on it the
branch it landed into and the project tip it left there. A later sync, plain
or for one run, but not a `--from`, judges each repo whose branch holds such a
commit that the branch it takes in lacks:

- where the branch it takes in holds a tip a landing of `<b>` left (a landing
  into it, or into a branch it took in since), that commit is the base, and
  the sync carries only the repo's own commits, those beyond it, onto the
  branch's tip, as onto a branch rewritten under it: what it holds below the
  base is an old copy of what `<b>` landed.
- otherwise a sync that would replay the repo refuses as `pin` `taken for one
  run`, listing `<b>`'s commits it holds. A landing of `<b>` that `rwv abort`
  undid has not landed. The choices, where `<b>` stands, are to land it first
  or to take its new work in again with `rwv sync --target <b>`; and always to
  say which of the two facts below is true of `<b>`, to merge the target in
  with `rwv sync --from <T>`, which rewrites nothing, or to reset the repo to
  the target with `--reset-to-target`.

**A `rwv land --target <b>` for one run** is recorded beside those: each repo's
commit the landing left on `<b>`, and what each replay of it by `rwv sync` or
`rwv land`, on either branch or a branch between them, makes of it. A repo is
judged by what the branch it takes in holds:

- where that branch holds the commit or something made of it, because `<b>`
  landed there, directly or by way of another branch, it is the base as one
  taken in is, so the sync carries only what this branch made since.
- otherwise it is this branch's own work still, and the sync replays it and says
  so. That holds where `<b>` has not landed, and where `<b>` gave the work up
  (`rwv sync --reset-to-target`) before it landed.

rwv does not see what a rewrite by hand or a host's squash makes of the commit.
Where `<b>` landed it so, the replay repeats what landed and may stop on a
conflict with it: `rwv abort`, then `rwv sync --taken-landed <b>` (below), which
the line names.

**What became of `<b>`, where rwv did not see it.** A landing is recorded only
by `rwv land` in this weave, and a branch that is gone may have been abandoned
or have landed, so rwv infers neither: two flags state it.

- `--taken-own <b>`: what this branch took in of `<b>`, or landed into it, is its
  own now, whatever `<b>` lands later. The take is let go, and those commits are
  replayed as this branch's own. `rwv land` takes the flag too.
- `--taken-landed <b>`: `<b>` has landed in the branch taken in by a way rwv did
  not see: squashed or rebase-merged on a host, or landed from another machine.
  The commit taken of it, or landed into it, is the base, and only this branch's
  own commits beyond that are carried, even where the branch taken in has not
  moved. The tip that held the others is kept in a restore point, which the
  output names (`taken-kept` under `--json`) and which stays: said of a branch
  that has not landed, nothing is lost. A repo whose setting merges, or whose
  own commits hold a merge, is not replayed: the merge keeps both, and the take
  is let go.

Each repeats per branch, and refuses (`inapplicable-flag`) a branch this one
neither took in nor landed into for one run, or has let go, one branch stated
both ways, and a run with `--from`, which replays nothing. Where a run refuses over several takes, each command it prints
states all of them. The op record keeps what was stated, so `--continue` needs
no flag, and `rwv abort` puts the take back.

A take is let go by a plain sync once `<b>`'s landing is on the target, whether
the sync carried this branch's commits past it or merged with it, and so is a
commit the repo no longer holds or that the target holds. A later
`--target <b>` records the commits it took in afresh.

Sync runs no install hooks. Where the take-in changed an input of the project
the weave root presents — the project's `rwv.toml` or `rwv.lock`, or a member's
manifest an enabled integration reads, such as `Cargo.toml` — sync says so and
names `rwv materialize`, the verb that re-derives the generated state.

An uncommitted version of a file an enabled integration writes in the project
repo does not refuse: sync keeps the checkout as a restore point, names it, sets
the version aside and regenerates the file. Every other uncommitted change to a
tracked project file refuses as `edits` `dirty`, a `static-files` source among
them, since no integration writes one.

Where a rebase resolved a declared derived path to the target's version, sync
names the paths: what was replayed there is not what landed, and they want
regenerating from their source of record.

## Refusals

| Axis | State | When |
|---|---|---|
| `edits` | `dirty` | for a repo it would rebase or fast-forward (tracked changes only) |
| `edits` | `drift left in place` | for a checkout whose edits it judges |
| `edits` | `moved and edited` | for a checkout whose edits it judges |
| `edits` | `unresolved` | for a checkout whose edits it judges |
| `edits` | `set back` | for a checkout whose edits it judges |
| `edits` | `carry interrupted` | for a checkout whose edits it judges |
| `edits` | `submodule behind` | for a checkout whose edits it judges |
| `edits` | `submodule at another commit` | for a checkout whose edits it judges |
| `edits` | `mid-operation` | for a repo it would rebase or fast-forward |
| `edits` | `lock unresolved` | wherever it judges it |
| `edits` | `commit mid-operation` | as it starts |
| `edits` | `replay differs` | when it first reads what the replay produced |
| `checkout` | `in another workspace` | for a member branch it would move |
| `push-branch` | `diverged` | for a branch it would move, or the target, unless all the branch holds beyond its push branch is on the branch it lands on |
| `push-branch` | `behind` | for a branch it would move |
| `name` | `no-such-branch` | for the branch `--from` names, where it exists nowhere |
| `unparseable-project` | `malformed` | when the `rwv.lock` committed at the project tip it reads does not load, or the project's `rwv.lock` does not load after the project repo is replayed |
| `unparseable-project` | `at` | for the target, or the branch `--from` names |
| `unparseable-project` | `mid-operation` | when it first reads what the merge or replay produced, and at its `--continue` while the resolved `rwv.toml` does not parse |
| `pin` | `none` | for a member of the workspace it runs in |
| `pin` | `off lineage` | for a member it would merge, or that would follow while the branch has dependents (one it would replay has its own commits beyond the base carried onto the branch instead) |
| `pin` | `taken for one run` | for a repo it would replay onto the branch it takes in, which holds no landing of the take's branch |
| `pin` | `not on declared branch` | with `--from` on a declared branch, for a member the named branch declares on another branch |
| `pin` | `unreachable` | for a pin of the target's lock as last fetched, naming `rwv fetch` |
| `pin` | `backwards` | for a member of the workspace it runs in, before anything moves |
| `pin` | `unmerged` | for a member it would not move whose pin the branch and the target each changed, neither containing the other or one of them taken back, and for a `dependency` or `reference` member whose pin the branch changed and the target removed, before anything moves |
| `pin` | `would be unreachable` | with `--reset-to-target`, where only the tip the reset moves the member off reaches a commit a live lock pins |
| `target` | `no target` | where no `--from` names a branch to merge, since it takes in only a feature's target |
| `target` | `unrecorded` | for the project repo's checked-out branch |
| `target` | `gone` | for the target its record names, before anything moves |
| `target` | `dependents` | with `--reset-to-target`, where another weave branch lands into the branch it resets |
| `target` | `dependent lacks the tip` | where it would rebase this branch; nothing moves |
| `target` | `dependent checked out elsewhere` | where it would rebase this branch; nothing moves |
| `target` | `dependent on another machine` | where it would rebase this branch; nothing moves |
| `target` | `dependent moved mid-operation` | as a carry moves the dependents' branches |
| `target` | `record changed` | before anything moves, until the change is accepted or the old value restored |
| `history` | `contradicted` | with a `--history` differing from the setting the target records for a repo |
| `alignment` | `on branch` | for a member it would move |
| `alignment` | `on branch with stray commits` | for a member it would move |
| `alignment` | `detached` | for a member it would move |
| `alignment` | `detached with unpushed commits` | for a member it would move |
| `alignment` | `project detached` | since it needs a checked-out branch |
| `protected` | `declared` | where carrying a dependent along would rewrite its member branch |
| `missing-lock-merge-driver` | `attribute absent` | before it writes anything |
| `missing-lock-merge-driver` | `config absent` | before it writes anything |

A repo that needs more than a fast-forward, where the target records no `history`
for it and no `--history` gives one, refuses as `unmigrated` `history-unset`:
`rwv doctor --migrate` prints the `rwv branch set-history` line that records one.

A branch diverged from its push branch is not refused when everything it holds
beyond the push branch is already on the branch it lands on: that is reported
as landed, and the sync goes on. It refuses when a superseded tip of the
upstream is all that reaches those commits (the fact `rewritten`: the upstream
was rewritten), and when it holds commits never pushed.

`inapplicable-flag` refuses `--history` with `--from`, and a `--reset-to-target`
naming a repo the sync takes nothing into; `--target` with `--from` is a usage
error, exit 2. `rwv sync` contacts no remote: the
target, each branch it moves and their upstreams are read as last fetched, and
work a remote holds comes in by `rwv fetch` or `rwv pull` first. A conflict stops the sync with its op record kept
(`op-parked`): resolve it in the checkout named, then `rwv sync --continue`, or
`rwv abort` to put every repo back at its starting state.

Three stops concern the project repo's `rwv.toml`. Where the VCS left regions of
it in conflict, the stop lists each entry in conflict with the value on each
side, and `rwv sync --continue --keep yours` or `--keep incoming` writes the
merge of both sides, marked resolved, taking that side for each. Where the VCS
merged it as text with no conflict but the result differs from the merge of both
sides' values, the sync stops as `edits` `replay differs`, listing each entry
that differs: `--keep text-merge` keeps the text merge as the VCS made it, and
`--keep working` takes the working copy's `rwv.toml`. Where the merged text does
not parse, the sync stops as `unparseable-project` `mid-operation`, naming the
parser's error: edit `rwv.toml` until it parses, mark it resolved, then `rwv
sync --continue`. `rwv abort` puts every repo back from any of them.

## Invocation

```
rwv sync [--from <branch>] [--target <T>] [--reset-to-target <repo>]...
         [--taken-own <branch>]... [--taken-landed <branch>]...
         [--history <linear|merge|ff-only>] [--json] [-j <N>] [--project <name>]
rwv sync --recurse [-j <N>] [--project <name>]
rwv sync --continue [--keep <yours|incoming|text-merge|working>]
```

- `--from <branch>` — merge this weave branch's history in for one run.
- `--target <T>` — take in `T` instead of the record's target, for one run.
  The record is unchanged.
- `--reset-to-target <repo>` — move this repo's branch to its merge source
  after a restore point; repeat per repo. `projects/<name>` names the project branch.
- `--taken-own <branch>` — what this branch took in of `<branch>`, or landed into
  it, for one run is its own now; repeat per branch (above).
- `--taken-landed <branch>` — `<branch>`, taken in or landed into for one run, has
  landed by a way rwv did not see; repeat per branch (above).
- `--history` — how a repo holding new work takes in, for this run, where the
  target records no `history` for it: `linear`, `merge` or `ff-only`. A value
  differing from a recorded one is refused.
- `--json` — emit machine-readable output (see Output below).
- `-j <N>` — align up to `N` members in parallel once the take-in is done. Default `1`.
- `--project <name>` — operate on this project instead of the active project.
- `--recurse` — then sync each workspace whose checked-out branch lands into
  this one, depth first, a branch before those landing into it, each as that
  workspace's own `rwv sync`. Before anything moves, each workspace where an
  operation stands, naming that operation's `--continue` and `rwv abort`, or
  whose checkouts hold uncommitted edits, is printed and skipped with the
  branches beneath it. A branch checked out nowhere that lacks its parent's
  tip as the run leaves it is reported with the `rwv workweave create` that
  opens it. Each branch that did not take in its target is listed at the end.
- `--continue` — resume a sync a conflict stopped; every parameter comes from
  the op record.
- `--keep <yours|incoming|text-merge|working>` — with `--continue`: how to
  settle the `rwv.toml` the stop left, marking it resolved; refused where it
  was edited since the stop. `yours` and `incoming` take that side's value in
  each region both sides changed (`yours` is the branch checked out, or the
  branch a carry replays); `text-merge` and `working` settle the stop that
  found a text merge differing from the merge of the values (above).
- `--take-as-finished` — with `--continue`: take the branch of each repo whose
  replay result its record cannot account for (`replay-unrecorded`) as the
  integration's result, as it stands. The relock pins it, and no pin is moved
  by a guess at which commit became which.
- `--allow-conflict-markers <path>` — with `--continue`: accept the
  conflict-marker lines a file marked resolved holds in this path of a repo, as
  a file that holds such lines on purpose does. Repeat per path. Without it, a
  file marked resolved that still holds a marker refuses the resume.
- `--abandon-interrupted` — with `--continue`: end each write the operation
  began that a kill or a failed step cut short and that can no longer be
  finished, because the checkout moved since. The checkout is left as it
  stands, what the write held is kept as a restore point (`rwv restore-point
  list`), and the operation goes on.

Run `rwv sync --help` for the full clap surface.

## Output

Text output is one line per repo that moved (`fast-forwarded`, `follows`,
`rebased onto`, `merged`, `reset`), a `merged:` line for each range holding a
merge that a rebasing setting integrated by a merge commit, the commits beyond the target's pin each
member's landing branch holds, a line per member file placement, the
`rwv materialize` line when a materialized input changed, and a closing
`rwv sync: took in <branch>`. Each dependent the sync judged gets a line: one it
carried along (`carried '<dep>' along`, the tip it left kept in a `rebased`
restore point, and a `re-pinned ... in the carried '<dep>'` line for each pin of
it whose commit the rebase dropped), one it left where it stands (naming its workspace and
`rwv sync --recurse` here or `rwv sync` there), and one that has landed
(`'<dep>' has landed into '<branch>': nothing to carry`). With nothing to take
in it prints `<project>: already contains <branch>`.

Under `--json`, output is one pretty-printed envelope:

```
{
  "$schema": "<url>",
  "outcomes": [],
  "placements": [ { "path": "...", "absolute_path": "...", "files": { ... } }, ... ],
  "members": [ { "kind": "...", "path": "...", "absolute_path": "...", ... }, ... ],
  "renamed": [ { "path": "...", "renamed": [ { "kind": "...", "path": "...", "message": "...", ... } ] }, ... ],
  "complete": true,
  "refused": [ ... ],
  "advisories": [ ... ],
  "reports": [ { "kind": "merged" | "rebased" | "taken-kept", "path": "...", ... }, ... ]
}
```

`outcomes` is empty: `rwv land` fills it. `reports` lists each range the sync
integrated by a merge commit (`merged`, with the `merge`) and each branch it
rebased (`rebased`, with the tip it `was` and the `restore_point` holding it),
and each repo whose commits of a branch stated landed were left behind
(`taken-kept`, with the branch `taken`, the tip it `was` and the
`restore_point` that stays); a
resumed sync reports the ones its earlier runs made as well. Each checkout whose files the sync
moved gets a placement record under `placements`: `path`, `absolute_path` (the
checkout the files are in), and `files` (`reflinked`, `hardlinked`, `written`).

`members` lists the member checkouts a dropped entry pruned (`pruned`) or could
not prune (`prune-refused`). A `prune-refused` record carries `refused`, each
state the checkout was judged in that refused the removal, with that state's
choices, or the `refusal` token when the removal was refused on a condition, and
the full `message`. Its checkout is left on disk with no manifest naming it: the
sync still completes and clears its op record, then exits 1, so `rwv abort` does
not apply and re-running the sync does not prune it; `rwv member remove <path>
--delete` removes it once nothing the refusal named stands.

A merge can go through where one side renamed a file and the other renamed it to
another name (`two-ways`: both are there), deleted it (`deleted`: it is there
under its new name), or added a file to a directory the first one moved
(`left-behind`: it is still in the old place). The sync prints one line for each
such file, saying what each side did and what is there, and `renamed` lists them
by repo, `(project)` for the project repo, each with that line as its `message`.
A resumed sync tells the ones its earlier runs placed as well.

`refused` carries each judged line of a refusal with its choices. `advisories`
carries a `derived-state-stale` record, naming `rwv materialize` and the inputs
that moved, when the take-in changed a materialized input.

`complete` is true when the sync ran to its end and cleared its op record, and
false when it refused or a conflict stopped it.

Schema:

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.2/docs/reference/schemas/sync.json (`rwv explain sync --schema` prints it in full)

## Exit codes

- `0` — the sync completed, or there was nothing to take in.
- `1` — it refused before anything moved, a conflict stopped it with its op
  record kept, or it completed with a checkout it could not prune.
- `3` — under `--recurse`, a branch of the tree did not take in its target;
  each is listed at the end with why.

## Examples

Take the target's new work in, as the target's `history` setting says:

```
rwv sync
```

Take it in by rebasing where the target records no setting:

```
rwv sync --history linear
```

Merge a release branch's history into this one:

```
rwv sync --from stable
```

List the states a sync refused on:

```
rwv sync --json | jq '.refused[] | {path, axis, state}'
```
