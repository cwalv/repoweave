# rwv doctor

## Purpose

Run convention checks on the workspace. By default, checks are scoped to
the active project: its manifest, lock, workspace files, and integration
health (cargo-workspace, vscode-workspace, etc.), in the workspace doctor
runs in. Run in a workweave, it reads that workweave; run in the primary, it
reads the primary, and of each workweave of the project only what the primary
records of it (its registry entry, its marker, its operation record), never
the contents of its checkouts: a workweave's edits, alignment, permissions
and clone topology are reported by a run in that workweave and by `--all`. Use `--all` to run the
full weave-wide scan that includes orphan detection across every project and
the integration findings of the primary and of every workweave, each led by
where it is and printing its repair as `rwv -C <there> ...`, and `orphaned-clone` per workweave against that workweave's own
project. Run in a workweave, `--all` reads the weave from the primary. `--fix`
repairs only the workspace doctor runs in, so `--fix --all` refuses in a
workweave and writes nothing: `rwv doctor --fix` repairs the workweave,
`rwv doctor --all` reads the whole weave, and the refusal prints the
`rwv -C <primary> doctor --fix --all` line that repairs the primary.

The check is intentionally pure: filesystem scanning happens up front, then
a closed enum (`CheckViolation`) is reduced to violations. Each variant has
a stable kebab-case `kind` tag — agents key off `kind` to dispatch
follow-up actions.

## What a run reads of a checkout

Of each member checkout it reads, doctor reads what the VCS records of the
checkout and the metadata of its tracked files: the size and timestamps the
VCS recorded for each file, the walk over them its own status makes, and each
tracked file's permissions. It reads no tracked file's bytes or attributes, so
a run costs what the VCS's status in each checkout would.

Edits are read as the VCS's status reads them, from the size and timestamps
it recorded for each file. A file whose bytes changed while its size and
timestamps did not reads as unchanged to doctor, as it does to the VCS: on a
filesystem with coarse or unreliable timestamps, with the VCS told not to
trust a file's change time (git: `core.trustctime=false`), or after a tool
that restores timestamps (`rsync -t`, `cp -p`, `touch -r`). The recovery is
the VCS's own: have it forget what it recorded of each file while keeping
what the next commit records, so it compares every file's bytes again, then
run doctor. It touches no file in the working tree (git:
`git ls-files -s -z | git update-index -z --index-info` in the member).

## Invocation

```
rwv doctor [--all] [--project <name>] [--locked] [--json] [--fix] [--abandon-lost-pins <checkout>]...
           [--merge-edited-drift <checkout>]... [--set-aside-edited-drift <checkout>]...
           [--take-files-as-edits <checkout>]...
           [--abandon-interrupted] [--drop-unknown-keys] [--drop-unrecognized-refs]
           [--release-unreadable-claims <path>]...
           [--release-unreadable-claims-on <target>]
           [--release-unreachable-claims <path>]...
           [--forget-gone-workspace <dir>] [--kind <kind>]...
rwv doctor --migrate
rwv doctor --end-where-it-stands <id>
```

- `--migrate` migrates state an earlier release wrote, weave-wide, from the
  primary or from inside any workweave, and takes no other flag: not `--all`,
  `--project`, `-w` or any `--fix` consent. `--fix` never runs it. See `rwv explain unmigrated`.
  It also lays `.rwv-op-lease` at the root of every workspace, which keeps rwv
  0.28.4 and earlier from writing there. To go back to one of them, end every
  stopped command and operation with this release, delete that file at each root
  and `.rwv-owned-digests` in each project folder there, and don't use this
  release there afterwards: its next command that writes lays the file again.
  What is lost is rwv's own record of what it last wrote.

- `--all` runs checks across every project under `projects/` and enables
  weave-wide orphan detection (repos on disk that belong to no project).
  Without `--all`, only the active project (or the one `--project` names) is
  checked, and orphan detection is skipped; a workspace with no active project
  has nothing to narrow to and is scanned weave-wide (a repo absent from the active project may belong to another
  project — flagging it as orphaned would produce false positives). What a
  run reads follows that scope: a bare run in a workweave opens no other
  workweave and no other project's checkouts, and a bare run in the primary
  opens no workweave's checkouts and no other project's, except where a finding is
  judged against the weave itself (the history other projects record for a
  member this project lists, the pins other projects hold for it, the
  operation records that decide whether a starting state is orphaned, the
  workweave registry of the project).
- `--locked` exits zero iff every repo's tip matches its `rwv.lock`
  entry. Prints one line per repo to stdout: `<repo>: ok`, `<repo>: tip <sha> ≠
  lock <sha>`, `<repo>: missing on disk (lock pins <sha>); run `rwv update` to
  materialize it`, or `<repo>: lock pins unknown revision <sha>`. A feature
  checkout holding commits beyond its pins is the ordinary state a landing
  records itself, and `--locked` exits non-zero for it, so it is not a
  precondition for work in progress. Mutually exclusive with `--fix` and
  `--json`.
- `--json` emits machine-readable output (see Output below). Mutually
  exclusive with `--locked` and `--fix`. Honors the same scoping as the
  default text output: project-scoped by default, weave-wide with `--all`.
- `--kind <kind>` narrows the report to the named finding kinds (repeatable):
  a violation's `kind`, or an integration issue's (`tool-missing`,
  `surfacing`, `member-incompatibility`, …). An unknown name refuses, listing
  the valid set. The exit code reflects the filtered view, text and `--json`
  alike: any finding in it exits non-zero, warnings included — so CI fails on
  a missing ecosystem tool with `rwv doctor --kind tool-missing`, while the
  same warning leaves an unfiltered run green. With `--fix`, only findings
  of the named kinds are repaired, so one drifted file can be repaired
  without the other repairs in scope. Mutually exclusive with `--locked`.
- `--fix` repairs every finding marked **Auto-fixable** in
  `docs/reference/doctor-findings.md`. That page carries the mark on each
  finding it documents, alongside what the repair does and why the findings
  it does not mark are left to you. The set is not restated here: a second
  copy goes stale the first time an arm moves, and the one an operator reads
  is the last to be corrected. A finding marked **Report-only by default**
  is repaired only when you also pass the flag named in its entry —
  `--abandon-lost-pins <checkout>`, which is refused without `--fix`. Idempotent. Mutually exclusive with `--locked` and
  `--json`.
- `--abandon-lost-pins <checkout>` (repeatable; refused without `--fix`) widens `--fix` by
  exactly one arm: the named workweave checkout, whose pinned revision is in
  no clone, is relinked onto the canonical clone's HEAD, and the pin is given
  up. Whether the pinned commits are really gone is a judgment about each
  checkout, so the flag has no form that names none: each
  `dangling-link-unfetched` finding prints the line with its checkout, and a
  path that is no workweave checkout of the run refuses. Named for what it
  destroys.
- `--release-unreadable-claims-on <TARGET>` is refused with `--all`.
- `--release-unreadable-claims <path>`, `--release-unreadable-claims-on <TARGET>`,
  `--release-unreachable-claims <path>` and `--forget-gone-workspace <dir>`
  (each refused without `--fix`) release a claim or hold that `--fix`
  otherwise only reports: a landing claim or takeover guard whose record this
  release cannot read, a claim whose holder is on a host this one cannot
  reach, and what a workspace gone for good still holds. Each names what the
  claim's holder loses if it still runs; the finding that needs one prints
  the flag. Whether a holder on another host still runs is a judgment about
  that holder, so `--release-unreachable-claims` (repeatable) takes the path
  its finding prints, the claim file of a `claim-holder-unreachable` or the
  checkout of a `checkout-busy` `other-host`, and has no form that names none;
  a claim file that is none of them refuses. `--forget-gone-workspace` puts what
  only the record of a deleted checkout holds in a restore point first, and
  refuses over a record that is locked or does not read.
- `--end-where-it-stands <id>` ends the one cut-short run that has this entry
  id, and no other, where it can go neither on nor back or its record cannot be
  read: every command that writes refuses while one stands, and prints this
  line. Nothing is written or removed but the end of that run, and the output
  names each thing it left, what git still has locked, what was moved aside,
  what never ran and where the run's text is kept, with exit status 3. A run
  that goes on or back after all is ended that way. It takes no other flag and
  no `-w`.
- `--abandon-interrupted` (refused without `--fix`) ends each write of rwv's
  own that a kill or a failed step cut short in a checkout of this workspace
  and that can no longer be finished, because the checkout or its branch
  moved after it, or because no workspace holds the record of its operation any
  more. It abandons only the interruption: the checkout is left as
  it stands, everything it holds is kept as a restore point first (`rwv restore-point
  list`), and the next reading takes it from there. Nothing is lost. Without
  it, `--fix` finishes what it can and names the rest with this flag.
- `--drop-unknown-keys` (refused without `--fix`) removes each key the
  project's `rwv.toml` holds that this rwv does not take, keeping the checkout
  as a restore point first and committing only that removal. A key it does not
  take may be one a newer rwv wrote, so plain `--fix` leaves every such key
  where it stands and names it; the flag is named for what it destroys.
- `--drop-unrecognized-refs` (refused without `--fix`) removes each ref below
  `refs/rwv/` that this rwv did not file (`unrecognized-starting-state-ref`),
  keeping the commit it points at as a restore point first where no branch
  reaches it. A ref it did not file may be one a newer rwv filed, so plain
  `--fix` leaves every such ref where it stands and names it.
- `--set-aside-edited-drift <checkout>` (repeatable; refused without `--fix`) is the other choice
  for the same checkouts, named one by one. It
  points the checkout's HEAD at the tip its files hold, has the VCS set the
  listed files' edits aside (for git, `git stash push` of those files), and
  checks the branch out, so each file holds the moved tip's content and the
  move's other files are refreshed. The set-aside record is based on the tip
  the files held, so it holds the edits alone; the report prints the command
  that merges them back onto the moved tip (for git, `git stash apply <stash>`). A
  checkout named by both flags refuses.
- `--take-files-as-edits <checkout>` (repeatable; refused without `--fix`) is the choice for
  the named checkout, on a branch that differs from its HEAD and whose VCS holds no
  record of where it last stood (`edits` `drift left in place`, which names
  it). It records that the checkout's files stand on the branch's tip and
  writes nothing to them, so every difference reads as an edit from then on.
  Use it where none of the differences is the move of the branch under the
  checkout reversed: a difference that is would then read as an edit and
  could be committed. Setting every difference aside with the VCS is the
  other choice, and keeps them all. Without the flag `--fix` writes nothing to
  such a checkout and names it; each finding prints the line with its
  checkout, because whether a difference is the branch's move reversed is a
  judgment about each one, and a path that is no checkout of the run refuses. It acts
  only on checkouts of the workspace it runs in.
- `--merge-edited-drift <checkout>` (repeatable; refused without `--fix`) widens `--fix` for the
  named checkout, whose branch moved
  under it and that holds files both that move and an edit here changed, or
  something standing where the move puts a path (`edits` `moved and
  edited`). Without it `--fix` writes nothing to such a checkout and
  refuses, naming it, as plain `rwv doctor` does and as every verb judging
  the checkout's edits does. With it, the checkout's working copy and its record
  are kept as a restore point (`rwv restore-point list`), its HEAD is pointed at the tip
  its files hold, and the VCS merges every edit onto the branch (for git,
  `git checkout -m <branch>`), refreshing the move's other files. A change
  recorded for the next commit refuses the flag first, writing nothing. A
  file the merge does not resolve is left conflicted and refused as `edits`
  `unresolved` until it is resolved and marked resolved. Any end short of a
  clean merge names the restore point with the commands that show the edits as
  they stood and put them back. Where the VCS kept the edits in a record of
  its own that every checkout of the clone shares (for git from 2.55, a
  stash entry, on a conflict), the report names it and prints the command
  that drops it. A file declared
  derived takes the moved tip's content, the report naming it apart with the
  command that shows the edit in the restore point. Each flag acts only on
  checkouts of the workspace it runs in; another workspace's is refused with
  its `rwv -C <workspace>` line. Neither acts on a checkout holding a file
  the VCS does not compare with what it records (ignored; for git,
  also marked assume-unchanged or skip-worktree), or something in the way of the move:
  the first refusal prints the command that has the VCS compare the file,
  or the move-aside. Where the VCS refuses the merge or the set-aside, its
  own words are printed and the checkout is left `edits` `set back`, whose
  choices are the step it asks for and the flag again, which carries the
  edits onto wherever the branch is then. A checkout of the run that holds no
  such file is already resolved, and the flag says so and succeeds; a path
  that is no checkout of the run refuses (`inapplicable-flag`).

A value naming a checkout already in the state its flag produces (a checkout already
relinked, recorded, resolved, or whose hold is released) succeeds with `<path>: already
<state>; nothing to do`, so a run killed part way is finished by running the same command
again; a value naming nothing the run covers refuses. A released claim file leaves no
trace, so `--release-unreadable-claims`, `--release-unreadable-claims-on` and a claim-file
value of `--release-unreachable-claims` keep the refusal.

**`--fix` deletes no branch.** Branches are deleted by the deletion rule, run
by `rwv branch delete`, `rwv workweave delete` and `rwv land --retire`;
doctor reports where a checkout stands against the branch it should be on
(`alignment`) and removes nothing from a repo's refs.

Run `rwv doctor --help` for the full clap surface.

## Which weave `--fix` repairs

`--fix` arms fall into two classes, scoped differently on purpose. The
question the classes answer is whether the weave you invoked doctor from
determines what gets repaired.

**Weave-scoped arms — the invoking weave sets the scope.** Integration
content regeneration, surfacing symlinks, the lock merge driver's attribute
line and config, and the record / working-tree / state-hygiene
drift arms all repair state that
exists once *per weave*. Run inside a workweave, they repair that workweave
and nothing else: primary's copy of the same file is left alone, including
primary's own drift, and the drift scan does not enumerate sibling weaves at
all. Repairing primary is a separate `rwv doctor --fix` run from primary;
`--fix --all` run inside a workweave refuses rather than repair it.
Run at primary, these arms repair primary's own copy — except the drift and
state-hygiene arms, which additionally enumerate every workweave primary
parents, a scope only primary can name.

**Workspace-rooted arms — the invoking weave is ignored.** The workweave-index
migration, the canonical-store migration and reattach arms, the
workweave-registry prune and adopt arms, the dangling-parent re-point, the
dangling-active-project and unreadable-active-project clears, and the
weave-root-identity-conflict clear all act on state the workspace holds in exactly one place, so they take the
primary path unconditionally — from primary and from any workweave alike.
This is not an oversight in the weave-scoping above; there is nothing
weave-local for them to bind to:

- A workweave's `projects/<project>/` is a **linked worktree** of primary's
  clone, so `refs/heads/*` is one physical ref database shared by every
  weave. git keeps only `HEAD` and `refs/worktree/*` per worktree
  (for git, `git rev-parse --git-path refs/heads` from inside a workweave resolves
  into primary's `.git`). A per-weave view of these refs would be a shadow of
  the shared store, not a separate store.
- The registry that records which workweaves exist is one file, kept in the
  directory primary's project clone shares with its worktrees. A workweave's
  project checkout reaches that same file, so there is no workweave-local copy
  to write instead.
- The active-project pointer is a primary-only selector, and the only place it
  exists. `.rwv-active` and `.rwv-workweave` name the same fact — which
  project a tree belongs to — and are **mutually exclusive**: a primary root
  carries the pointer, a workweave root carries the marker, never both. So a
  dangling selector has exactly one file to clear, and no per-weave copy to
  choose between.

### The exclusivity rule, and the arm that enforces it

Because the two files are mutually exclusive, they are one tier of the
project-resolution chain rather than two ranked ones:

```
--project > -w prefix > (.rwv-active | .rwv-workweave)
```

Nothing about a directory's *shape* distinguishes a primary root from a
workweave root — both hold `projects/` and registry directories — so the
identity file is the whole of the distinction, and a tree carrying both has
two answers with nothing keeping them in agreement. `rwv doctor` reports that
as `weave-root-identity-conflict`.

`--fix` repairs one of its three sub-kinds, and the split is not symmetric:

- **`registered-workweave`** — the marker names this workspace's primary, and
  that primary's workweave index records this exact directory as one of
  its workweaves. Evidence held *outside* the tree settles the identity, so
  the pointer is provably the redundant copy. `--fix` deletes `.rwv-active`
  and leaves the marker.
- **`marker-unverifiable`** — the marker itself cannot witness what it
  claims: unreadable, missing the required `parent` or `name` field,
  or naming a `primary:` that verifies as no workspace at all. Report-only —
  a marker that cannot prove its own claim cannot prove which file is the
  stray either. Never auto-fixed: repairing the marker (`rwv doctor --migrate`
  names one an earlier release wrote without its `name`; a dangling or
  unreadable one needs a hand edit) is a
  separate step from clearing the pointer.
- **`unwitnessed`** — the marker parses and verifies, but names a different
  primary, or names this primary with no registry entry pointing back at this
  directory (the usual cause: a workweave copied with `cp -r`, whose registry
  entry still names the original). Report-only. Deleting either file would be
  a guess, and the marker in particular carries `primary` and `parent` values
  that exist nowhere else.

The discriminator is deliberately the registry's entry for this directory and
not "does this tree reach a workweave index". Every workweave's project checkout
reaches the one index its primary does, so reaching one says nothing about
identity.

Like the other arms in this class, the scan starts from primary
unconditionally: `--fix` run inside workweave A will clear a stray pointer in
sibling workweave B, because the registry that classifies both lives only at
primary.

## Output

Default text output is one human-readable line per finding, grouped by
severity, except that five classes of reclamation findings each collapse into
one count line naming `rwv doctor --fix` as what prunes them:
`stale-registry-entry`, a `stale-checkout-registration` whose directory is
gone, `dead-op-lease`, and `orphaned-starting-state` in its `redundant` and
`live` forms. `--kind <kind>` itemizes them, and so does `--json`, which also
carries `workweave-tree-integrity/foreign-primary-other-workspace`, a finding
the text output leaves out. When a finding is a refusal class, trailing
`rwv explain <token>` lines go to stderr. Each line opens `[<severity>: <token>] <source>:`, where `<token>`
is the finding's `kind`, or `<kind>/<sub-kind>` for a finding with a
sub-kind — the name `rwv explain <token>` serves the finding's entry under. A
run with no finding to show says so on stderr: `doctor: no findings`. Under `--json`, output is the envelope:

```
{
  "$schema": "<url>",
  "violations": [ { "kind": "...", ... }, ... ],
  "issues": [ { "kind": "...", "integration": "...", "severity": "...", ... }, ... ],
  "advisories": [ { "kind": "derived-state-stale", "remedy": "rwv materialize", "inputs": [ ... ] }, ... ],
  "plugins": [ { "name": "...", "path": "...", "shadowed": false }, ... ],
  "resolution": { ... }
}
```

The `$schema` URL points to the committed schema artifact. Variants are
discriminated by the `kind` tag — `abandoned-trash`, `alignment`, `cargo-patch-shadowing`, `cargo-version-skew`, `checkout-busy`, `checkout-interrupted`, `checkout-unrecorded-clean`, `claim-holder-unreachable`, `claim-owner-unreachable`, `claim-unopenable`, `claim-unreadable`, `clone-topology`, `confusable-siblings`, `dangling-active-project`, `dangling-reference`, `dead-op-lease`, `ended-outside-record`, `entry-unreadable`, `head-unreadable`, `history-disagreement`, `ignored-manifest-key`, `interrupted-checkout-write`, `interrupted-clone`, `listed-known-key`, `lock-merge-driver-unreadable`, `marked-bare`, `member-permissions`, `missing-canonical-clone`, `missing-lock-merge-driver`, `op-stopped`, `orphaned-clone`, `orphaned-record`, `orphaned-starting-state`, `phantom-merge-driver`, `pin`, `projectless-dir`, `projects-dir-unreadable`, `provenance`, `record-drift`, `role-disagreement`, `stale-branch-record`, `stale-checkout-registration`, `unanchored-restore-point`, `uninitialized-submodule`, `unknown-segment-clone`, `unmigrated`, `unnameable-project`, `unparseable-project`, `unreadable-active-project`, `unreadable-holder`, `unreadable-op-record`, `unreadable-owned-state`, `unreadable-workweave-index`, `unrecognized-starting-state-ref`, `weave-root-identity-conflict`, `working-tree-drift`, `workweave-drift`, `workweave-tree-integrity`.
Every per-repo variant carries `path` (manifest-relative) and
`absolute_path` (fully resolved). Variants with subkinds
(`alignment`, `checkout-busy`, `checkout-interrupted`, `clone-topology`, `dead-op-lease`, `interrupted-checkout-write`, `member-permissions`, `missing-lock-merge-driver`, `orphaned-starting-state`, `pin`, `provenance`, `record-drift`, `stale-checkout-registration`, `uninitialized-submodule`, `unmigrated`, `unparseable-project`, `unreadable-workweave-index`, `weave-root-identity-conflict`, `working-tree-drift`, `workweave-drift`, `workweave-tree-integrity`) carry an additional `sub_kind` field.
`workweave-tree-integrity` carries `workweave_dir` and a `sub_kind`
(`dangling-parent`, `duplicate-name`, `foreign-primary`, `foreign-primary-other-workspace`, `misnamed-dir`, `nested-workweave-dir`, `parent-chain-anomaly`, `project-checkout-gone`, `stale-registry-entry`, `unreadable-marker`, `unregistered-dir`, `unregistered-workweave`).

`advisories` lists the standing conditions the checkout raises, each with the
verb that resolves it as `remedy` and the workspace-relative `inputs` that
raised it; it is empty, not absent, when there are none. `resolution` is the
resolved weave root, workweave and project, and is absent when no project
resolves.

The `plugins` array is the PATH inventory of `rwv-*` executables found at
run time. Each record carries `name` (the verb typed as `rwv <verb>`: the file
name after `rwv-`, less its `PATHEXT` extension on Windows), `path` (absolute,
with the file's real name), and `shadowed` (`true` when another file for the
same verb runs instead — one in an earlier `PATH` entry, or on Windows one in
the same directory whose extension comes earlier in `PATHEXT` — with
`shadowed_by` naming the winner). An empty array means no
`rwv-*` executables were found. Plugin presence is **never** a failed check —
the inventory is the audit surface for the PATH trust boundary, not a health
gate. The exit code is unaffected by this field.

Surfacing violations (missing or mis-resolved symlinks in the active
project's surfacing set) are reported as `core` integration warnings in
the text output; they are emitted through the same integration-issue channel
as per-integration check results, so under `--json` they are `issues[]`
records with `kind` `surfacing` rather than `violations[]` records.

`member-incompatibility` findings travel that same integration-issue channel,
as `issues[]` records keyed `member-incompatibility`; the kebab-case tag is
also the message prefix. Doctor is the **standing observation
arm** for the category — `rwv update --remote` reports the same finding at the moment it
creates one. Neither gates: nothing refuses on this category, and `--fix`
cannot repair it.

### Findings `--fix` does not repair, and the verb that does

- `derived-state-stale`, and an integration the project disables that left
  generated state behind: run `rwv materialize`, which re-derives it.
  `--fix` has no arm for either.
- A checkout marked `missing` (status prints the same `next:` line): run
  `rwv update`, which brings it up.
- `unmigrated`: run `rwv doctor --migrate`.

Schema:

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.4/docs/reference/schemas/doctor.json (`rwv explain doctor --schema` prints it in full)

## Exit codes

- `0` — clean, or every finding is warning-severity (without `--kind`).
- non-zero — an error-severity finding (violation or integration issue), or
  an error occurred resolving the workspace. Under `--kind`, any finding the
  filter admits exits non-zero regardless of severity, text and `--json`
  alike — naming a warning-severity kind such as `tool-missing` is how a CI
  gate escalates it.

## Examples

Get a JSON report of violations for the active project:

```
rwv doctor --json
```

Get a weave-wide JSON report (all projects, orphan detection enabled):

```
rwv doctor --all --json
```

Find every member whose checkout does not stand at its pin, and the paths
involved (weave-wide):

```
rwv doctor --all --json | jq '.violations[] | select(.kind == "pin")'
```

Repair every finding marked Auto-fixable, safe drift (records that match
a known ancestor) included:

```
rwv doctor --fix
```

## Common errors

- *missing-lock-merge-driver* on a project repo — the checked-out commit's
  `.gitattributes` lacks `rwv.lock merge=rwv-lock` (a `merge=ours` line
  counts as lacking it), or the clone's config does not define
  `merge.rwv-lock.driver`. Run `rwv doctor --fix`: it writes the
  line, committing only that (declining while an operation is in progress),
  and sets up the config. The driver an earlier release wrote,
  `merge=rwv-ours`, `merge.rwv-ours.driver` or another command in
  `merge.rwv-lock.driver`, is *unmigrated* `lock-driver` instead, migrated by
  `rwv doctor --migrate`.
- *phantom-merge-driver* — a `.gitattributes` line in a managed repo assigns
  an `rwv-`-prefixed merge driver rwv does not define. Git resolves
  `merge=<name>` through `merge.<name>.driver` config and falls back to a
  textual merge, silently, when nothing defines the name — and only rwv
  writes or defines names under the `rwv-` prefix, so the line will never do
  anything. Report-only: use `merge=rwv-ours` for a derived path whose
  target-side copy should win during replay, or drop the line. The inverse is
  deliberately not reported — declaring a path derived is each repo's own
  choice.
- *stale-branch-record* — the project records how a branch lands, and the
  branch exists no more: not here, on no remote as last fetched, and no
  workspace is on it. `--fix` drops the record, each named.
- *record-drift* with `sub_kind: live-recorded` — what the VCS records for a
  path differs from HEAD for a reason no move under the checkout shows.
  `--fix` leaves it: commit it if it is your change, or set it aside (for git,
  `git stash push`) if it is not, which commits nothing and loses nothing.
- *orphaned-clone* — a directory under a registry path that isn't listed in
  any `rwv.toml`. Only surfaced under `--all`. Either move it to the path its
  remote's URL places it at under the primary weave root and run
  `rwv member add --adopt` with that path, or remove it.
- *surfacing: `<file>` is not surfaced* (or *symlink resolves to …*) — the
  framework Axis-1 surfacing check found a missing or mis-resolved symlink
  in the active project's surfacing set. Run `rwv doctor --fix` to
  re-surface the symlink. If a file, a folder or a link
  of yours stands there, the warning is marked not-safe-to-fix: `--fix` makes
  the other links and leaves it. To have the link, move or remove what stands
  there, then rerun `--fix`.
- *surfacing: `<lock>` at the weave root is a real file a tool wrote where its
  link belongs* — a lock file's write that missed its link (a tool renaming
  over a link that dangled, or writing where the link was missing). Safe to
  `--fix`, which takes it into `projects/<project>/` and restores the link.
  A project's copy that was changed is kept as a restore point first. Where it
  can't be, the finding names both copies and is not auto-fixed: delete the
  project's to keep the root's, or the root's to keep the project's, then re-run
  `--fix`.
- *surfacing: `<file>` resolves into project `<other>`* — a weave-root
  symlink surfaces a SHARED name out of a project other than the one the
  weave root presents. Shared names — every surfaced name except
  `<project>.code-workspace`, which cannot collide and so may be surfaced
  for any project — follow `.rwv-active` (a workweave's `.rwv-workweave`)
  and nothing else. Run `rwv doctor --fix` scoped to the presented project
  to reclaim the name. `--project X` does not produce this state: a repair
  scoped to a project the root does not present surfaces only X's
  per-project names.
- *workweave-tree-integrity / dangling-parent* — a workweave's `.rwv-workweave`
  marker records a `parent:` path that no longer exists on disk (the parent
  was retired or deleted out-of-band). Run `rwv doctor --fix` to re-point
  the marker to the primary workspace. Branch names are left untouched. Once
  fixed, re-run `rwv sync` or `rwv land` from the workweave.
- *workweave-tree-integrity / parent-chain-anomaly*, *unregistered-dir*,
  *foreign-primary* — other marker tree anomalies; report-only (`--fix` does
  not auto-remediate them).
- *member-incompatibility* — a value rwv seeded once and then stepped back
  from (an `Ownership::DefaultOnly` key) is incompatible with what the
  workspace members require: today, a `go.work` go directive below the
  highest `go` in the members' `go.mod` files, which the go toolchain
  refuses to build. **Not drift** — the value is the operator's by contract,
  so `rwv doctor` still reports the file itself as clean and `--fix` cannot
  repair this (it re-runs activation, which will not overwrite the value).
  The two remedies are both yours: raise the directive in `go.work`, or lower
  the requirement in the member's `go.mod`.
