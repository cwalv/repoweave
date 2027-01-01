# Doctor findings

Every finding `rwv doctor` reports carries a kebab-case `kind` tag: one token
per condition. Before 1.0 a token is renamed only with a CHANGELOG entry that
says so. This page has one entry per `kind`, under that exact token, so a
finding you met in the terminal can be looked up without translation.

Each `rwv doctor` line is written to stand on its own: it names the rule it is
enforcing and the command that repairs it, and you should never need this page
to act on one. What this page adds is the part a one-line message cannot carry
— why the rule exists, why `--fix` declines to act where it does, and where to
read further.

## Finding your entry

Each line of the default text output opens with the finding's severity and
its tag, in the spelling `rwv explain` takes: `[error: dangling-reference]`, or
`[warning: working-tree-drift/safe-to-fix]` for a finding with a sub-kind.
`--json` carries the same tag as `kind` and `sub_kind`; this prints it in that
spelling:

```bash
rwv doctor --json | jq -r '.violations[] | .kind + (
    if .sub_kind == null then ""
    elif (.sub_kind | type) == "string" then "/" + .sub_kind
    else "/" + (.sub_kind | keys[0]) end)'
```

The two `sub_kind` shapes are why that expression looks the way it does: a
sub-kind with no fields of its own is a plain string, one that carries fields
is a single-key object whose key is the tag.

Findings an integration raised sit on a second array and take the same two
shapes in their `kind`:

```bash
rwv doctor --json | jq -r '.issues[] |
    (if (.kind | type) == "string" then .kind else (.kind | keys[0]) end)'
```

These kinds carry a `sub_kind`: `alignment`, `checkout-busy`,
`checkout-interrupted`, `clone-topology`,
`dead-op-lease`, `interrupted-checkout-write`, `record-drift`, `member-permissions`,
`missing-lock-merge-driver`, `orphaned-starting-state`, `pin`, `provenance`,
`stale-checkout-registration`, `unmigrated`, `unparseable-project`,
`uninitialized-submodule`, `unreadable-workweave-index`,
`weave-root-identity-conflict`,
`working-tree-drift`, `workweave-drift`, `workweave-tree-integrity`. Where the
sub-kind decides the disposition the entry has a sub-heading per `sub_kind`;
where it only narrows what was found, one entry covers them all.

`rwv explain <kind>` serves a kind's entry. A kind that a refused verb also
routes to has, ahead of its sub-kinds, the states the refusal prints and the
choices each state offers. A finding with a sub-kind is
looked up as `rwv explain <kind>/<sub-kind>`, for example
`rwv explain working-tree-drift/safe-to-fix`: that serves the sub-kind's own
entry, or the kind's entry where one covers them all. A sub-kind only one kind
carries resolves on its own as well. One that several kinds carry, as
`safe-to-fix` is, refuses with `ambiguous-explain-token` and lists the
spelling for each kind.

The full wire shape is in [Formats](./formats.md), and the committed JSON
Schema is `docs/reference/schemas/doctor.json`.

## Summary index

| `kind` (and `sub_kind` where applicable) | Severity | `--fix` disposition |
|---|---|---|
| [`confusable-siblings`](#confusable-siblings) | Warning | Report-only |
| [`orphaned-clone`](#orphaned-clone) | Warning | Report-only |
| [`unknown-segment-clone`](#unknown-segment-clone) | Error | Report-only |
| [`dangling-reference`](#dangling-reference) | Error | Report-only |
| [`unparseable-project`](#unparseable-project) / `unknown-key` | Error | Report-only by default (`--drop-unknown-keys`) |
| [`unparseable-project`](#unparseable-project) / `malformed` | Error | Report-only |
| [`pin`](#pin) / `none`, `unreachable`, `behind`, `unpinned`, `diverged` | Error | Report-only |
| [`pin`](#pin) / `ahead` | Warning | Report-only |
| [`ignored-manifest-key`](#ignored-manifest-key) | Warning | Report-only |
| [`listed-known-key`](#listed-known-key) | Warning | Report-only |
| [`head-unreadable`](#head-unreadable) | Error | Report-only |
| [`marked-bare`](#marked-bare) | Error | Auto-fixable |
| [`projects-dir-unreadable`](#projects-dir-unreadable) | Error | Report-only |
| [`projectless-dir`](#projectless-dir) | Warning | Auto-fixable |
| [`abandoned-trash`](#abandoned-trash) | Warning | Auto-fixable |
| [`interrupted-clone`](#interrupted-clone) | Warning | Report-only |
| [`unnameable-project`](#unnameable-project) | Warning | Report-only |
| [`missing-lock-merge-driver`](#missing-lock-merge-driver) (`attribute-absent`, `config-absent`) | Warning | Auto-fixable |
| [`lock-merge-driver-unreadable`](#lock-merge-driver-unreadable) | Warning | Report-only |
| [`phantom-merge-driver`](#phantom-merge-driver) | Warning | Report-only |
| [`stale-branch-record`](#stale-branch-record) | Warning | Auto-fixable |
| [`dangling-active-project`](#dangling-active-project) | Error | Auto-fixable |
| [`unreadable-active-project`](#unreadable-active-project) | Error | Auto-fixable |
| [`weave-root-identity-conflict`](#weave-root-identity-conflict) / `registered-workweave` | Error | Auto-fixable |
| [`weave-root-identity-conflict`](#weave-root-identity-conflict) / `marker-unverifiable`, `unwitnessed` | Error | Report-only |
| [`unmigrated`](#unmigrated) / `marker-name`, `index-path`, `member-keys`, `discard-unrecognized`, `gita-integration`, `lock-driver`, `digests-format`, `op-record-schema`, `starting-state-refs`, `branch-records`, `history-unset` | Error | Migrated by `rwv doctor --migrate` |
| [`unmigrated`](#unmigrated) / `below-floor` | Error | Report-only |
| [`unreadable-holder`](#unreadable-holder) | Warning | Report-only by default (`--forget-gone-workspace`) |
| [`unreadable-owned-state`](#unreadable-owned-state) | Error | Report-only |
| [`unreadable-workweave-index`](#unreadable-workweave-index) / `rebuildable` | Error | Auto-fixable |
| [`unreadable-workweave-index`](#unreadable-workweave-index) / `newer` | Error | Report-only |
| [`workweave-tree-integrity`](#workweave-tree-integrity) / `dangling-parent`, `unregistered-workweave`, `stale-registry-entry` | Warning | Auto-fixable |
| [`workweave-tree-integrity`](#workweave-tree-integrity) / `parent-chain-anomaly`, `unregistered-dir`, `foreign-primary`, `foreign-primary-other-workspace`, `unreadable-marker`, `misnamed-dir`, `nested-workweave-dir` | Warning | Report-only |
| [`workweave-tree-integrity`](#workweave-tree-integrity) / `duplicate-name` | Warning | Report-only |
| [`workweave-tree-integrity`](#workweave-tree-integrity) / `project-checkout-gone` | Warning | Auto-fixable |
| [`workweave-drift`](#workweave-drift) / `missing`, `dangling-link` | Error | Auto-fixable |
| [`workweave-drift`](#workweave-drift) / `missing-unfetched`, `link-in-place` | Error | Report-only |
| [`workweave-drift`](#workweave-drift) / `dangling-link-unfetched` | Error | Report-only by default (`--abandon-lost-pins`) |
| [`workweave-drift`](#workweave-drift) / `extra` | Warning | Report-only |
| [`member-permissions`](#member-permissions) (`writable-reference`, `read-only-member`) | Warning | Auto-fixable |
| [`role-disagreement`](#role-disagreement) | Warning | Report-only |
| [`history-disagreement`](#history-disagreement) | Warning | Report-only |
| [`stale-checkout-registration`](#stale-checkout-registration) / `directory-gone`, `directory-moved` | Warning | Auto-fixable |
| [`stale-checkout-registration`](#stale-checkout-registration) / `record-held`, `directory-stands`, `workweave-directory-gone`, `held-by-operation` | Warning | Report-only |
| [`clone-topology`](#clone-topology) / `standalone-in-workweave`, `disconnected-weave-clone`, `wrong-parent-worktree`, `weave-clone-is-worktree` | Error | Report-only |
| [`missing-canonical-clone`](#missing-canonical-clone) | Warning | Report-only |
| [`uninitialized-submodule`](#uninitialized-submodule) / `fetched` | Warning | Auto-fixable |
| [`uninitialized-submodule`](#uninitialized-submodule) / `unfetched` | Warning | Report-only |
| [`provenance`](#provenance) / `remote-url-mismatch`, `relative-remote`, `placement-disagreement` | Warning | Report-only |
| [`provenance`](#provenance) / `unresolvable-url` | Error | Report-only |
| [`alignment`](#alignment) / `on-branch`, `on-branch-with-stray-commits`, `detached`, `detached-with-unpushed-commits`, `unaligned`, `project-detached` | Warning | Report-only |
| [`record-drift`](#record-drift) / `safe-to-fix` | Warning | Auto-fixable |
| [`record-drift`](#record-drift) / `live-recorded` | Warning | Report-only |
| [`working-tree-drift`](#working-tree-drift) / `safe-to-fix` | Warning | Auto-fixable |
| [`working-tree-drift`](#working-tree-drift) / `live-edits` | Warning | Report-only |
| [`orphaned-starting-state`](#orphaned-starting-state) / `redundant` | Warning | Auto-fixable |
| [`orphaned-starting-state`](#orphaned-starting-state) / `live` | Warning | Auto-fixable |
| [`orphaned-record`](#orphaned-record) | Warning | Auto-fixable |
| [`ended-outside-record`](#ended-outside-record) | Warning | Auto-fixable |
| [`unrecognized-starting-state-ref`](#unrecognized-starting-state-ref) | Warning | Report-only by default (`--drop-unrecognized-refs`) |
| [`unanchored-restore-point`](#unanchored-restore-point) | Warning | Auto-fixable |
| [`op-stopped`](#op-stopped) | Warning | Report-only |
| [`unreadable-op-record`](#unreadable-op-record) | Warning | Report-only |
| [`entry-unreadable`](#entry-unreadable) | Warning | Report-only |
| [`dead-op-lease`](#dead-op-lease) (`owner-record-absent`, `owner-op-id-mismatch`) | Warning | Auto-fixable |
| [`claim-owner-unreachable`](#claim-owner-unreachable) | Warning | Auto-fixable |
| [`claim-unreadable`](#claim-unreadable) | Warning | Report-only by default (`--release-unreadable-claims`) |
| [`claim-holder-unreachable`](#claim-holder-unreachable) | Warning | Report-only by default (`--release-unreachable-claims`) |
| [`claim-unopenable`](#claim-unopenable) | Warning | Report-only |
| [`interrupted-checkout-write`](#interrupted-checkout-write) / `create`, `remove` | Error | Auto-fixable |
| [`interrupted-checkout-write`](#interrupted-checkout-write) / `create-in-an-operation`, `remove-in-an-operation` | Error | Report-only |
| [`checkout-busy`](#checkout-busy) / `rwv`, `left-running`, `vcs-mark`, `cut-short` | Warning | Report-only |
| [`checkout-busy`](#checkout-busy) / `other-host` | Warning | Report-only by default (`--release-unreachable-claims`) |
| [`checkout-unrecorded-clean`](#checkout-unrecorded-clean) | Warning | Auto-fixable |
| [`checkout-interrupted`](#checkout-interrupted) / `keyless` | Error | Report-only by default (`--abandon-interrupted`) |
| [`checkout-interrupted`](#checkout-interrupted) / `in-an-operation` | Error | Report-only |
| [`cargo-version-skew`](#cargo-version-skew) | Warning | Report-only |
| [`cargo-patch-shadowing`](#cargo-patch-shadowing) | Warning | Report-only |

The kinds on the `issues` array carry their severity and their `--fix`
authority on each finding (`severity`, `safe_to_fix`) rather than per kind, as
[The integration channel](#the-integration-channel) explains. Where the entry
states one answer for the whole kind, the table gives it:

| `kind` | `--fix` |
|---|---|
| [`tool-missing`](#tool-missing) | Never |
| [`managed-file-missing`](#managed-file-missing) | Per finding |
| [`managed-file-drift`](#managed-file-drift) | Per finding |
| [`managed-file-user-held`](#managed-file-user-held) | Never |
| [`surfacing`](#surfacing) | Per finding |
| [`config-rejected`](#config-rejected) | Never |
| [`malformed-settings`](#malformed-settings) | Never |
| [`member-incompatibility`](#member-incompatibility) | Never |
| [`derived-state-stale`](#derived-state-stale) | Never |
| [`disabled-integration-artifact`](#disabled-integration-artifact) | Never |
| [`integration-failed`](#integration-failed) | Per finding |
| [`core-finding`](#core-finding) | Per finding |

## Vocabulary used throughout

**Auto-fixable** — `rwv doctor --fix` repairs it without further input.

**Report-only** — `--fix` will not touch it, and that is a decision rather
than a gap. Either the repair needs a judgment rwv cannot make, or the state
is indistinguishable from work you meant to keep.

**Report-only by default** — `--fix` repairs it only when you also pass the
flag the entry names. The flag is named for the consequence it accepts, never
as a blanket override.

Every entry for a finding on the `violations` array opens with one of those
three marks, and the marks are the published statement of what `--fix` does.
`rwv doctor --help` and `rwv explain doctor` point here rather than restating
the set, and a test compares each mark against the code that repairs it — so an
arm that is added, removed or changes disposition without this page moving with
it fails the build.

Entries under [The integration channel](#the-integration-channel) carry no
mark, and that is a decision rather than an omission: on that channel `--fix`
authority is decided per finding and travels with it as `safe_to_fix`, so a
mark keyed to the kind would be false for one of the findings the kind covers.
The section says so where it starts.

**Safe class / live class** — a distinction applied to anything droppable. A
ref or starting state whose tip is already reachable from a live branch carries no
unique commits, so removing it loses nothing; a tip carrying commits nothing
else reaches is live work and is never removed automatically. The reasoning is
in [Shared-refs drift](../explanation/joints/shared-refs-drift.md).

---

## Portability of recorded names

### `confusable-siblings`

**Warning. Report-only.** Two recorded sibling identities differ only by ASCII
case: two projects under one parent directory, or two repo-path segments under
one parent within a project.

rwv holds the two as distinct identities and keeps resolving them byte-exactly
— this finding changes nothing about that, and stores no folded key. What it
reports is a portability hazard: a filesystem that folds case cannot hold both,
so a clone or fetch of this weave onto macOS or Windows collides. That is why
it fires on case-sensitive hosts too, where the pair is perfectly legal and
nothing else would notice until someone else's machine failed. `rwv init`
prints the same warning at mint, so a pair it creates is reported when it is
created rather than found later.

**What to do:** rename one of the two if this weave is meant to travel.
Never auto-fixed — which of two recorded identities should change is the
operator's call, and on the host that raised the warning nothing is broken yet.

**Residue:** the fold is ASCII, so it does not see non-ASCII confusables
(`ß`/`SS`, precomposed against decomposed). Those are the same class one size
down, and only a filesystem that actually folds them will report them.

## Manifest, lock, and repo registration

### `orphaned-clone`

**Warning. Report-only.** A directory under a registry path that no project's
`rwv.toml` lists. rwv will not remove a directory it was never told about. In a
workweave it is a clone that workweave's own project does not list, and the
finding carries the workweave.

**What to do:** to register it, move it to the path its origin URL places it
at under the primary weave root (the canonical path
[`rwv member add`](./cli.md#rwv-member-add-url-) describes), unless it already sits there,
and run `rwv member add --adopt <path>` with that path. Adopted at any other path, it
is registered there, and an `owned` or `dependency` entry then reports
[`placement-disagreement`](#placement-disagreement). `rwv member add <url>` registers
it only once it sits at that path; anywhere else it makes a second clone and
leaves this one standing. Or remove it with `rwv member remove <path> --delete`,
which leaves it, naming [what holds it](./cli.md#what-holds-a-checkout), while
something is only in it or needs it; in a workweave it leaves every clone of its
own, and removes a checkout. Note that without
`--all`, orphan detection is skipped entirely — a repo missing from the active
project may belong to another one, and reporting it would be a false positive.

### `unknown-segment-clone`

**Error. Report-only.** A repo under a top-level directory that is neither a
built-in registry (`github/`, `gitlab/`, `bitbucket/`, `local/`) nor named by
any project's `rwv.toml` — so unlike `orphaned-clone`, nothing ever walked
that directory to find it. Always checked, with or without `--all`: which
top-level directories count as registry segments is already a fact about
every project's manifest, not about which ones this invocation loaded. A
repo inside a member's checkout belongs to that member and is not reported,
and neither is anything reached only through a symlink at the weave root.

**What to do:** to register it, move it to the path its origin URL places it
at under the primary weave root (the canonical path
[`rwv member add`](./cli.md#rwv-member-add-url-) describes), unless it already sits there,
and run `rwv member add --adopt <path>` with that path. Adopted at any other path, it
is registered there, and an `owned` or `dependency` entry then reports
[`placement-disagreement`](#placement-disagreement). `rwv member add <url>` registers
it only once it sits at that path; anywhere else it makes a second clone and
leaves this one standing. Or remove the directory yourself.

### `dangling-reference`

**Error. Report-only.** An `rwv.toml` entry whose path is not on disk. An
entry whose `url` names no remote is reported as
[`unresolvable-url`](#unresolvable-url) instead, because `rwv update` cannot
clone it until the `url` is rewritten.

**What to do:** `rwv update` re-materializes it in place, or `rwv member remove <path>` drops
the entry if the repo is genuinely gone.

When a clone of the entry's URL stands at the path that URL places it at, and
no entry of the project names that path, the checkout was moved there ahead of
the move [`placement-disagreement`](#placement-disagreement) asks for. The
record's `clone_at_placement` names that path, and the message names the
repair, run from the primary weave: `rwv member place <path>`,
which re-keys the entry and carries its pin and settings, leaving the clone
where it stands. That clone is
not reported as an [`orphaned-clone`](#orphaned-clone). `rwv update` there would
clone the URL a second time at the recorded path.

### `unparseable-project`

A project directory exists but does not load: its `rwv.toml` or its `rwv.lock` failed to parse.

**Why.** A project rwv cannot see into must not read as a clean project with zero findings, so `rwv doctor` reports it at error severity. Its `message` names which of the two files failed and carries that file's remedy, and `manifest_path` always names the manifest, because it locates the project rather than the failure. State an earlier release wrote in `rwv.toml` is not this kind: it is `unmigrated`, which `rwv doctor --migrate` migrates.

**States.** A verb that judges a repo in one of these prints `rwv <verb>: <repo>: unparseable-project <state>`, with what the state lists beneath it, and refuses unless its row below says it completes.

| State | Means | Refused by |
|---|---|---|
| `unknown key` | the project's `rwv.toml` holds keys it does not take, in any table at any depth, and would load without them: each a typo, or written by a newer rwv; each is listed where it stands, with the verb that writes the key it is nearest to, filled with the value written under it | every verb that reads the project's `rwv.toml`; `rwv doctor` reports it instead; `rwv status` and `rwv prime` skip the project with a warning |
| `malformed` | the project's `rwv.toml` or `rwv.lock` does not parse, listed with the file that failed and the parser's error | `rwv sync` and `rwv land`, when the `rwv.lock` committed at the project tip it reads does not load, or the project's `rwv.lock` does not load after the project repo is replayed; `rwv switch`, when the `rwv.lock` of the project repo, or of the branch it switches to, does not load; `rwv doctor` reports it for every project |
| `at` | the `rwv.toml` at the tip of a live branch the verb acts on, not the checked-out one, does not parse, with the parser's error; a commit on that branch fixes it | `rwv sync`, for the target, or the branch `--from` names; `rwv land`, for the target, as the landing starts and at its `--continue`; the other verbs that act on that branch |
| `mid-operation` | the `rwv.toml` the operation's merge or replay of the project repo produced does not parse, listed with the parser's error: the two sides merged as text without a conflict into a file that is not a manifest, or a conflict in it was resolved into one. Under merge history the merge is in progress and the merged file is in the working tree, marked resolved; continuing commits it in the merge. Under linear history the replay finished and the replayed tip holds the file; continuing makes the resolved file part of that commit, which the replay wrote and nothing has published. A resolved file that parses under a working file that differs and does not parse stops here too, before anything is committed. A copy of a picked commit that stopped on `rwv.toml` commits the resolved file, which must parse | `rwv sync`, `rwv land` and `rwv pull --merge-upstream`, when it first reads what the merge or replay produced, and at its `--continue` while the resolved `rwv.toml` does not parse; `rwv cherry-pick --continue`, while the resolved `rwv.toml` does not parse; `rwv abort` runs |
| `commit` | the `rwv.toml` of a commit the verb reads by name does not parse, listed with the commit and the parser's error: one it copies from or compares with, or one it would check out or start a workweave at. The verb cannot tell which members the commit declares, so it moves and makes nothing; a commit is never rewritten, so nothing makes its `rwv.toml` parse | `rwv cherry-pick`, for the commit it ports, before anything moves; `rwv switch`, to a commit; `rwv workweave create --at` |

**Choices.** Each state's choices print under `choices:` in this order, with a directory named where a choice does not run where the verb did. A state with no row here prints none.

| State | Choice | Spelled | Where | Keeps work because |
|---|---|---|---|---|
| `unknown key` | remove the keys it does not take, committing only that | `rwv doctor --fix --drop-unknown-keys` | here | keeps the checkout as a restore point first; other edits stay uncommitted |
| `mid-operation` | edit rwv.toml until it parses, then mark it resolved | VCS action (git: `git -C <checkout> add -- <paths>`) | the checkout | marks the working file resolved as it stands; the operation is still in progress |
| `mid-operation` | let the operation go on with the resolved rwv.toml | the stopped operation's `--continue` | here | a merge commits it in the merge; a replay makes it part of the replayed tip; it stops again while the resolved file does not parse |
| `mid-operation` | abandon the operation that stopped | `rwv abort`, against the stopped operation's workspace | here | `rwv abort` moves only what the operation moved, back to where it found it |

**Where this sits.** [Formats](./formats.md) states the member-entry keys; [Upgrade rwv](../how-to/upgrade-rwv.md) walks through the migration.

#### `unknown-key`

**Error. Report-only by default.** Bare `rwv doctor --fix` leaves it; `--drop-unknown-keys` repairs it. The project's `rwv.toml` holds keys it does not take, in any table at any depth: the top level, a member entry, `[workweave]`, an `[integrations]` table (a table no built-in integration is named by counts whole) or a table nested in an integration's settings, and would load without them. Every verb that reads the manifest refuses, listing each key with its line and the key it is nearest to, and, where that key is one a verb writes, that verb filled with the value written under it. Each such key is a typo, or was written by a newer rwv than the one reading it, which [Upgrade rwv](../how-to/upgrade-rwv.md) answers. A key the file's `ignore-if-unknown` list names is not this finding: it is read as absent and reported as `ignored-manifest-key` ([Releases across machines](../explanation/joints/releases-across-machines.md)).

Plain `--fix` leaves them where they stand: a key may be one a newer rwv wrote, and removing it discards what it said. `--fix --drop-unknown-keys` keeps the checkout as a restore point, then removes the keys from the working file and from HEAD's, committing only that removal; it renames nothing. Where the file also holds what an earlier release wrote, the same run rewrites that first, in a commit of its own. Run the verb each key's line names to write what was meant.

#### `malformed`

**Error. Report-only.** Any other reason the project did not load. The message names which file failed and carries that file's remedy — the manifest is yours to edit, at the line the parser names; a lock that does not parse is restored from version control, and `rwv lock --commit` commits it; where no commit has one that reads, move `rwv.lock` out of the folder, and `rwv member pin <member> HEAD --commit` pins each member again. A repository entry with no `role` and an `enabled` that is not `true` or `false` are parse failures of this kind, each naming the line and what was expected; keys the file does not take, where nothing else keeps it from loading, are `unknown-key` instead. A field `rwv.lock` holds that this rwv does not read, at the top level or in a member's entry, is a lock a newer rwv wrote: upgrade, as [Upgrade rwv](../how-to/upgrade-rwv.md) says. `rwv sync` and `rwv land` refuse with it when the project's `rwv.lock` does not load after the project repo is replayed, and `rwv abort` rolls that operation back; an `rwv.toml` the replay or merge produced that does not parse stops as `mid-operation` instead.

`--fix` has no arm for it. Rewriting a manifest rwv could not parse would be guesswork, and choosing the commits a lock pins is a decision about state, not a repair.

**Means.** the project's `rwv.toml` or `rwv.lock` does not parse, listed with the file that failed and the parser's error

**Refused by.** `rwv sync` and `rwv land`, when the `rwv.lock` committed at the project tip it reads does not load, or the project's `rwv.lock` does not load after the project repo is replayed; `rwv switch`, when the `rwv.lock` of the project repo, or of the branch it switches to, does not load; `rwv doctor` reports it for every project

**Choices.** None: the state prints no choice.

### `pin`

A commit a lock pins is not there to be at: the lock has no entry for a member, or pins a commit that no ref in the clone reaches; or a verb would delete, move or overwrite the last ref that reaches a commit some project's live lock pins.

**Why.** A lock pins each member at a commit so that a fresh clone can build the project. With no entry there is nothing to reproduce, and a commit no ref reaches is one the remotes this clone has fetched no longer hold; the member is checked out on its declared branch at the tip of the remote's branch instead, so the weave is usable, and the lock is left as it was for you to settle. Removing the last ref that reaches a pinned commit leaves the pin unreachable: no clone can fetch it, and the lock describes a state nobody can recreate. A pin is live in every project of the weave, not only the one the verb runs in, because a member's clone is shared.

**States.** A verb that judges a repo in one of these prints `rwv <verb>: <repo>: pin <state>`, with what the state lists beneath it, and refuses unless its row below says it completes.

| State | Means | Refused by |
|---|---|---|
| `behind` | the checkout's commit is an ancestor of the commit the lock pins: the lock records commits the checkout lacks | `rwv push`; `rwv cherry-pick`, for a member it would copy onto; `rwv status` reports it |
| `ahead` | the checkout holds commits beyond the commit the lock pins, and each is pushed or pinned by another live lock, which the facts name; the commits are published with `rwv push` only where none is pushed yet | `rwv status` reports it; `rwv push` reports it and goes on; `rwv cherry-pick`, for a member it would copy onto |
| `unpinned` | the checkout holds the commits listed beyond the commit the lock pins, which no remote-tracking branch and no live lock reaches | `rwv push`; `rwv cherry-pick`, for a member it would copy onto; `rwv land`, in the target's workspace, or for a branch the target declares and nothing has checked out; `rwv status` reports it |
| `none` | the lock has no entry for the member, or there is no lock file; the checkout is on the declared branch at the tip of the remote's branch, or where it was found | `rwv push`; `rwv land` and `rwv sync`, for a member of the workspace it runs in; `rwv cherry-pick`, for a member it would copy onto that this branch's lock has no pin for; `rwv clone` does not refuse: it completes, lists the member and exits with status 3; `rwv lock`, `rwv update` and `rwv status` report it |
| `diverged` | neither the checkout's commit nor the commit the lock pins is an ancestor of the other | `rwv push`; `rwv status` reports it |
| `off lineage` | the repo's work is built on a commit the branch it would move into lacks: its base, the newest commit of its first-parent chain that a lock in the target's history pins or built on, or the commit its workspace recorded taking in from the target where the target was rewritten since, or one its branch took in of another branch, or landed into it, for one run, where that branch has landed in the target rewritten since, listed with the receiving branch | `rwv sync`, for a member it would merge, or that would follow while the branch has dependents (one it would replay has its own commits beyond the base carried onto the branch instead); `rwv land`, for a repo it would move, and for one whose recorded take-in the target no longer holds; `rwv update --remote --merge-upstream` and `rwv pull --merge-upstream`, for a feature's member |
| `taken for one run` | the repo's branch holds commits it took in for one run from another weave branch, `<b>`, by `rwv sync --target <b>`, which the branch it would move into lacks, and `<b>` has not landed there: moved onto that branch, they would become this branch's own, and once `<b>` lands they would be old copies of its work. The commits are listed. Once `<b>` has landed, `rwv sync` carries only this branch's own commits, those beyond what it took in, onto the branch it lands into. rwv knows a landing of `<b>` that `rwv land` made in this weave, and no other: where `<b>` was squashed or rebase-merged on a host, or landed from another machine, or was abandoned, say which is true. `rwv sync --taken-landed <b>` states that it landed there, and `--taken-own <b>`, on `rwv sync` or `rwv land`, that what this branch took in of it is this branch's own | `rwv sync`, for a repo it would replay onto the branch it takes in, which holds no landing of the take's branch; `rwv land`, for a repo it would move into its target, which holds no landing of the take's branch |
| `not on declared branch` | the lock pins a commit that neither the member's declared branch nor its upstream reaches, so the checkout sits detached at the pin | `rwv member pin`, for a commit that neither reaches; `rwv cherry-pick`, for a `dependency` or `reference` member's pin it would carry; `rwv sync`, with `--from` on a declared branch, for a member the named branch declares on another branch; `rwv land`, for a receiving branch that does not reach the target's pin, a `dependency` or `reference` member's branch that does not reach the feature's pin, or a receiving branch that does not fast-forward to the pin of a member the feature adds and put back behind its checkout; `rwv update` and `rwv status` report it |
| `unreachable` | the lock pins a commit that no ref in the clone reaches; the checkout is on the declared branch at the tip of the remote's branch | `rwv push`; `rwv sync`, for a pin of the target's lock as last fetched, naming `rwv fetch`; `rwv land`, for a pin of the target's lock, or its upstream's as last fetched, naming `rwv fetch`; `rwv clone`, `rwv update`, `rwv pull`, `rwv switch` and `rwv branch create` does not refuse: it completes, lists the member and exits with status 3; `rwv cherry-pick`, for a pin the ported commit or its parent holds; `rwv status` reports it |
| `off remote` | a live lock pins a commit that no remote-tracking branch of the member reaches after the pruning fetch, listed with the locks that pin it. Choices print only in a workspace whose checked-out branch's lock holds the pin: a feature's offers publishing it, a declared branch's offers publishing it where the member's checkout holds the pin, else pinning another commit; elsewhere the state is a fact and offers waiting | nothing refuses; `rwv fetch` and `rwv pull` report it |
| `backwards` | the checkout's commit does not descend from the pinned one. The lock follows where something stands in the old commit's place: the branch stood on the pinned commit and was rewritten off it, by a reword, an amend or a rebase. It asks where nothing does, because the branch is behind the pin or has nothing that the target lacks: that work is gone and not rewritten. It asks too where the pin was set by name or nobody can say, where the target has the pinned commit, and where git no longer knows that the branch once stood there | `rwv lock`, with or without `--repo`; `rwv update --remote`; `rwv cherry-pick`, for a member `--except` names; `rwv land` and `rwv sync`, for a member of the workspace it runs in, before anything moves; else such a pin moves only by name: `rwv member pin` moves it, as does a setter or a hand edit of the member's entry that `rwv lock --commit` commits |
| `unmerged` | a merge commit in the range being pushed joined two pins of one member that its parents changed, each under one declared branch, and the pushed tip pins neither merged with the other: a commit holding both. The merge and the pins are listed. A member the parents declare differently is listed and not refused. A commit at or after the merge that records re-pinning the member backward by name, to a commit reaching neither pin the merge left unmerged, waives it (`pin` waived); a commit made outside rwv records none, and a record whose old pin no parent's lock holds, or whose new pin its own lock does not, waives nothing and is listed. Before a merge: both sides decided about a `dependency` or `reference` member since their merge base, and taking either side would undo the other's decision. One took its pin back to a commit the base's pin contains, or removed the member, and the other moved the pin; or neither pin contains the other | `rwv push`; `rwv land`, for a `dependency` or `reference` member whose pin the feature and the target each changed, one of them taking it back or neither pin containing the other, and for one whose pin the feature changed and the target removed, before anything moves; `rwv sync`, for a `dependency` or `reference` member whose pin this branch and the target each changed, one of them taking it back or neither pin containing the other, and for one whose pin this branch changed and the target removed, before anything moves; `rwv pull --merge-upstream`, for a `dependency` or `reference` member whose pin one side took back and the other changed, or that the upstream removed and this branch moved, before anything moves |
| `waived` | a merge in the range being pushed left one member's pins unmerged, and a commit in the range at or after it, the merge's own included, records re-pinning the member backward by name to a commit that does not reach the pin the merge left. The merge, the re-pin that waived it and the verb that made it are listed. A landing that rebased the member records that re-pin in its project commit, from the commit the feature pinned to the one the rebase made of it, and is listed as such | nothing refuses; `rwv push` reports it and goes on |
| `would be unreachable` | a live lock pins a commit that only the restore points being dropped reach, listed with the locks that pin it | `rwv restore-point drop` and `rwv restore-point prune`; `rwv sync --reset-to-target`, where only the tip the reset moves the member off reaches a commit a live lock pins |

**Choices.** Each state's choices print under `choices:` in this order, with a directory named where a choice does not run where the verb did. A state with no row here prints none.

| State | Choice | Spelled | Where | Keeps work because |
|---|---|---|---|---|
| `behind` | C6: align members for the checked-out branch | `rwv update` | here | moves only what alignment moves |
| `behind` | C1: take in the incoming commits | `rwv update --remote --repo <m>` | any workspace | fast-forward only |
| `ahead` | C5: record it: the lock, and `rwv.toml` as it stands | `rwv lock --commit` | a workspace with the branch checked out | records only |
| `ahead` | pin what is checked out, and follow it from there on | `rwv member pin <m> HEAD --commit` | a workspace with the branch checked out | re-pins by name; the next lock takes the pin along again |
| `ahead` | C7: publish it | `rwv push --repo <m>` | here | adds only |
| `unpinned` | C5: record it: the lock, and `rwv.toml` as it stands | `rwv lock --commit` | a workspace with the branch checked out | records only |
| `unpinned` | keep them on this branch: give the member a branch of its own, and put the shared one back where something else holds it | `rwv member split-branch <m>` | a workspace with the branch checked out | moves no commit out of reach; the shared branch's tip stays on the new one |
| `unpinned` | C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| `unpinned` | pin what is checked out, and follow it from there on | `rwv member pin <m> HEAD --commit` | a workspace with the branch checked out | re-pins by name; the next lock takes the pin along again |
| `unpinned` | C3: take the incoming; yours is kept in a restore point | `rwv update --remote --reset-to-upstream <repo> --commit` | a workspace with the branch checked out | restore point first |
| `unpinned`, for `rwv land` | open it | `rwv workweave create <ww> --branch <W>` | here | moves only what alignment moves |
| `none` | C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| `none` | C1: take in the incoming commits | `rwv update --remote --repo <m> --commit` | any workspace | fast-forward only |
| `diverged` | C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| `diverged` | C3: take the incoming; yours is kept in a restore point | `rwv update --remote --reset-to-upstream <repo> --commit` | a workspace with the branch checked out | restore point first |
| `diverged` | C22: squashed, rebase-merged or on another lineage: reset yours to the target's here | `rwv sync --reset-to-target <m>` | the workspace with that feature | restore point kept; local only |
| `off lineage` | C22: squashed, rebase-merged or on another lineage: reset yours to the target's here | `rwv sync --reset-to-target <m>` | the workspace with that feature | restore point kept; local only |
| `off lineage` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-branch <m> <b>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `off lineage`, for `rwv land` | C36: take the target's new work in first | `rwv sync` | the workspace with that feature | by the target's setting; `rwv abort` undoes it |
| `off lineage`, for `rwv update` | C3: take the incoming; yours is kept in a restore point | `rwv update --remote --reset-to-upstream <repo> --commit` | a workspace with the branch checked out | restore point first |
| `off lineage`, for `rwv update` | C27: publish this commit under a branch name you choose | VCS action (git: `git -C <checkout> push <r> <sha>:refs/heads/<name>`) | any workspace | creates or fast-forwards |
| `off lineage`, for `rwv pull` | C3: take the incoming; yours is kept in a restore point | `rwv pull --reset-to-upstream` | a workspace with the branch checked out | restore point first |
| `off lineage`, for `rwv pull` | C27: publish this commit under a branch name you choose | VCS action (git: `git -C <checkout> push <r> <sha>:refs/heads/<name>`) | any workspace | creates or fast-forwards |
| `taken for one run` | land `<b>` into `<T>` first, then rerun: what this branch took in of it is then on `<T>`, and only its own commits are carried | — | nowhere | nothing changes |
| `taken for one run` | `<b>` has landed in `<T>` by a way rwv did not see (squashed or rebase-merged on a host, or landed from another machine): carry only this branch's own commits onto `<T>` | `rwv sync --taken-landed <b>` | here | what this branch held of `<b>` is kept in a restore point, which the output names; `rwv abort` undoes it |
| `taken for one run` | C22: squashed, rebase-merged or on another lineage: reset yours to the target's here | `rwv sync --reset-to-target <m>` | the workspace with that feature | restore point kept; local only |
| `taken for one run`, for `rwv sync` | what this branch took in of `<b>` is its own now: let the take go, and move those commits as this branch's own | `rwv sync --taken-own <b>` | here | every commit moves with the branch; `rwv abort` puts the take back |
| `taken for one run`, for `rwv land` | what this branch took in of `<b>` is its own now: let the take go, and move those commits as this branch's own | `rwv land` with the flags it was run with, and `--taken-own <b>` | here | every commit moves with the branch; `rwv abort` puts the take back |
| `taken for one run`, for `rwv sync` | keep building on `<b>` until it lands: take its new work in again for one run | `rwv sync --target <b>` | here | by the target's setting; `rwv abort` undoes it |
| `taken for one run`, for `rwv sync` | merge `<T>` in for this run instead: a merge commit rewrites nothing, so every dependent stays as it stands | `rwv sync --from <T>` | here | merges only; `rwv abort` undoes it |
| `not on declared branch` | C19: wait until the PR lands or its branch is deleted, then rerun | — | nowhere | nothing changes |
| `not on declared branch` | C15: copy these commits onto `<b>` | VCS action (git: `git -C <checkout> cherry-pick -x <ids>`); then `rwv lock --commit` | where `<b>` is checked out | a copy adds only |
| `not on declared branch` | C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| `not on declared branch` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member set-branch <m> <branch>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `not on declared branch`, for `rwv cherry-pick` | C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit`; then rerun with `--except <m>` | here | re-pins by name; restore point for a checkout on no branch |
| `unreachable` | C33: look for what may be published but not yet fetched | `rwv fetch` | any workspace | downloads only |
| `unreachable` | add a remote for `<url>`, under a name no remote has | VCS action (git: `git -C <checkout> remote add <r> <url>`) | any workspace | config only |
| `unreachable` | C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| `unreachable` | C19: wait until the PR lands or its branch is deleted, then rerun | — | nowhere | nothing changes |
| `off remote` | C22: squashed, rebase-merged or on another lineage: reset yours to the target's here | `rwv sync --reset-to-target <m>` | the workspace with that feature | restore point kept; local only |
| `off remote` | C7: publish it | `rwv push --repo <m>` | here | adds only |
| `off remote` | C27: publish this commit under a branch name you choose | VCS action (git: `git -C <checkout> push <r> <sha>:refs/heads/<name>`) | any workspace | creates or fast-forwards |
| `off remote` | C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| `off remote` | C19: wait until the PR lands or its branch is deleted, then rerun | — | nowhere | nothing changes |
| `backwards` | bring the branch back to the pinned commit | VCS action (git: `git -C <checkout> merge --ff-only <pin>`) | the checkout | refuses over an edit in its way; the pinned commit or the target holds every commit the branch had |
| `backwards` | bring the branch back to the pinned commit | VCS action (git: `git -C <checkout> reset --keep <pin>`) | the checkout | refuses over an edit in its way; the pinned commit or the target holds every commit the branch had |
| `backwards` | pin what is checked out, and follow it from there on | `rwv member pin <m> HEAD --commit` | a workspace with the branch checked out | re-pins by name; the next lock takes the pin along again |
| `backwards` | C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| `backwards`, for `rwv update` | C3: take the incoming; yours is kept in a restore point | `rwv update --remote --reset-to-upstream <repo> --commit` | a workspace with the branch checked out | restore point first |
| `unmerged` | C26: merge `<pin>` in as a merge commit | VCS action (git: `git -C <checkout> merge --no-ff <pin>`) | the checkout | a merge adds only |
| `unmerged` | C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| `unmerged`, for `rwv land` | keep this side's: take the other side in at its pin, then pin yours again | `rwv member pin <m> <rev> --commit`; `rwv sync`; `rwv member pin <m> <pin> --commit` | a workspace with the branch checked out | re-pins by name; the pin is then this side's change alone |
| `unmerged`, for `rwv land` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member remove <m>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `unmerged`, for `rwv sync` | keep this side's: take the other side in at its pin, then pin yours again | `rwv member pin <m> <rev> --commit`; `rwv sync`; `rwv member pin <m> <pin> --commit` | a workspace with the branch checked out | re-pins by name; the pin is then this side's change alone |
| `unmerged`, for `rwv sync` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member remove <m>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `unmerged`, for `rwv pull` | keep this side's: take the other side in at its pin, then pin yours again | `rwv member pin <m> <rev> --commit`; `rwv pull --merge-upstream`; `rwv member pin <m> <pin> --commit` | a workspace with the branch checked out | re-pins by name; the pin is then this side's change alone |
| `unmerged`, for `rwv pull` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv member remove <m>` | a workspace with the branch checked out | re-pins by name, restore point kept |
| `would be unreachable` | C7: publish it | `rwv push` | here | adds only |
| `would be unreachable` | C27: publish this commit under a branch name you choose | VCS action (git: `git -C <checkout> push <r> <sha>:refs/heads/<name>`) | any workspace | creates or fast-forwards |

**Where this sits.** [Lock as derived](../explanation/joints/lock-as-derived.md); [Reconcile repos](../how-to/reconcile-repos.md); [Destructive operations](../explanation/destructive-operations.md).

#### `none`

**Error. Report-only.** The lock has no entry for a member the manifest lists. Only raised for a project that has a lock file; a project with no lock yet is a separate, unlocked state. **What to do:** `rwv member pin <repo> <rev> --commit` gives the member its pin, or `rwv update --remote --repo <repo> --commit` pins its upstream's tip. `rwv lock` gives a member no first pin.

**Means.** the lock has no entry for the member, or there is no lock file; the checkout is on the declared branch at the tip of the remote's branch, or where it was found

**Refused by.** `rwv push`; `rwv land` and `rwv sync`, for a member of the workspace it runs in; `rwv cherry-pick`, for a member it would copy onto that this branch's lock has no pin for; `rwv clone` does not refuse: it completes, lists the member and exits with status 3; `rwv lock`, `rwv update` and `rwv status` report it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| C1: take in the incoming commits | `rwv update --remote --repo <m> --commit` | any workspace | fast-forward only |

#### `unreachable`

**Error. Report-only.** The lock pins a commit this clone cannot resolve: a lock written against history that was never fetched here. The entry is kept as a finding rather than dropped, because dropping it would leave the repo with no pin to compare against, which reads as healthy. **What to do:** `rwv fetch` brings in the history that may hold it, or `rwv member pin <repo> <rev>` pins a reachable commit if the lock is the stale side.

**Means.** the lock pins a commit that no ref in the clone reaches; the checkout is on the declared branch at the tip of the remote's branch

**Refused by.** `rwv push`; `rwv sync`, for a pin of the target's lock as last fetched, naming `rwv fetch`; `rwv land`, for a pin of the target's lock, or its upstream's as last fetched, naming `rwv fetch`; `rwv clone`, `rwv update`, `rwv pull`, `rwv switch` and `rwv branch create` does not refuse: it completes, lists the member and exits with status 3; `rwv cherry-pick`, for a pin the ported commit or its parent holds; `rwv status` reports it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C33: look for what may be published but not yet fetched | `rwv fetch` | any workspace | downloads only |
| add a remote for `<url>`, under a name no remote has | VCS action (git: `git -C <checkout> remote add <r> <url>`) | any workspace | config only |
| C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| C19: wait until the PR lands or its branch is deleted, then rerun | — | nowhere | nothing changes |

#### `behind`

**Error. Report-only.** The checkout is at an ancestor of its pin: the lock records commits the checkout lacks. **What to do:** `rwv update` moves the checkout to the pin, or `rwv member pin <repo> <rev>` with the checkout's commit pins it by name, moving the pin back.

**Means.** the checkout's commit is an ancestor of the commit the lock pins: the lock records commits the checkout lacks

**Refused by.** `rwv push`; `rwv cherry-pick`, for a member it would copy onto; `rwv status` reports it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C6: align members for the checked-out branch | `rwv update` | here | moves only what alignment moves |
| C1: take in the incoming commits | `rwv update --remote --repo <m>` | any workspace | fast-forward only |

#### `ahead`

**Warning. Report-only.** The checkout holds commits beyond its pin, and each is pushed or pinned by another project's live lock: the ordinary state between committing and `rwv lock`, so `rwv doctor` warns and exits as it does for any warning. **What to do:** `rwv lock --commit` records the checkout's commit. A pin set by name it leaves: `rwv member pin <repo> HEAD --commit` records the commit there.

**Means.** the checkout holds commits beyond the commit the lock pins, and each is pushed or pinned by another live lock, which the facts name; the commits are published with `rwv push` only where none is pushed yet

**Refused by.** `rwv status` reports it; `rwv push` reports it and goes on; `rwv cherry-pick`, for a member it would copy onto

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C5: record it: the lock, and `rwv.toml` as it stands | `rwv lock --commit` | a workspace with the branch checked out | records only |
| pin what is checked out, and follow it from there on | `rwv member pin <m> HEAD --commit` | a workspace with the branch checked out | re-pins by name; the next lock takes the pin along again |
| C7: publish it | `rwv push --repo <m>` | here | adds only |

#### `unpinned`

**Error. Report-only.** The checkout holds commits beyond its pin that no remote-tracking branch and no live lock reaches, listed: nothing but this checkout holds them. An error, except for an `owned` or `fork` member on a branch in a feature checked out, whose landing records the checkout's commit: there it is a warning. **What to do:** `rwv lock --commit` records them; in a feature, `rwv land` records them as it lands. A pin set by name `rwv lock` leaves: `rwv member pin <repo> HEAD --commit` records them there.

**Means.** the checkout holds the commits listed beyond the commit the lock pins, which no remote-tracking branch and no live lock reaches

**Refused by.** `rwv push`; `rwv cherry-pick`, for a member it would copy onto; `rwv land`, in the target's workspace, or for a branch the target declares and nothing has checked out; `rwv status` reports it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C5: record it: the lock, and `rwv.toml` as it stands | `rwv lock --commit` | a workspace with the branch checked out | records only |
| keep them on this branch: give the member a branch of its own, and put the shared one back where something else holds it | `rwv member split-branch <m>` | a workspace with the branch checked out | moves no commit out of reach; the shared branch's tip stays on the new one |
| C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| pin what is checked out, and follow it from there on | `rwv member pin <m> HEAD --commit` | a workspace with the branch checked out | re-pins by name; the next lock takes the pin along again |
| C3: take the incoming; yours is kept in a restore point | `rwv update --remote --reset-to-upstream <repo> --commit` | a workspace with the branch checked out | restore point first |
| open it (for `rwv land`) | `rwv workweave create <ww> --branch <W>` | here | moves only what alignment moves |

#### `diverged`

**Error. Report-only.** Neither the checkout nor its pin is an ancestor of the other. **What to do:** `rwv member pin <repo> <rev>` pins the checkout's commit, or another commit you choose, by name, or `rwv update` moves the checkout to the pin once its own commits are kept on a branch.

**Means.** neither the checkout's commit nor the commit the lock pins is an ancestor of the other

**Refused by.** `rwv push`; `rwv status` reports it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| C3: take the incoming; yours is kept in a restore point | `rwv update --remote --reset-to-upstream <repo> --commit` | a workspace with the branch checked out | restore point first |
| C22: squashed, rebase-merged or on another lineage: reset yours to the target's here | `rwv sync --reset-to-target <m>` | the workspace with that feature | restore point kept; local only |

### `ignored-manifest-key`

**Warning. Report-only.** The project's `rwv.toml` holds a key this rwv does
not know, and its `ignore-if-unknown` list names it, so the key is read as
absent. `project` names the project, `key` the key's path in the file, and
`nearest` the known key it is nearest to, if any. A newer rwv wrote it, or the
list names a typo, which every rwv then ignores. `rwv status` prints the same
line.

**What to do:** a key a newer rwv wrote is that rwv's to read: upgrade to read
it. A typo is corrected by renaming the key in `rwv.toml` to the one meant;
the next verb that writes the file drops the list's entry for it.

### `listed-known-key`

**Warning. Report-only.** The project's `rwv.toml` lists in `ignore-if-unknown`
an entry naming a key this rwv reads. This rwv reads the key as ever, but a
release that reads the list and not the key would ignore it, which a key rwv
writes for itself never asks for. `project` names the project, `entry` the
entry as the file spells it, and `key` the path of the key it names. `rwv
status` prints the same line.

**What to do:** nothing by hand: the next verb that writes `rwv.toml` removes
the entry.

### `head-unreadable`

**Error. Report-only.** A repo present under a registry directory whose HEAD
could not be read. Every freshness comparison for that repo — pin,
drift, provenance — is unevaluated, and reporting the read failure is what
keeps the repo from looking clean.

**What to do:** the `error` field carries what git said. A directory that is
not a git repo, a corrupt `.git`, and a permissions problem all land here.

**Also a sync failure kind.** One condition, one name, so `rwv land --json`
reports a repo whose HEAD it could not read under this same kind, as a per-repo `failure.kind` rather than a `rwv doctor` violation.
The text lands in `message` there instead of `error`, and land raises it for
one case a scan cannot see: the source lock pinning a version the source
workspace itself could not resolve, which leaves land with no HEAD to compare
against for a reason that is nothing to do with the repo in front of it.

### `marked-bare`

**Error. Auto-fixable.** A member's clone in the primary weave, or the project's
own repo, holds a working copy while its repository is recorded as having none
(git: `core.bare = true` in the clone's own config). The VCS refuses every
command there that needs a working copy, so every verb that opens the clone
stops, and a workweave cannot be deleted while its clones are in this state.
Checkouts linked to the clone, as a workweave's are, are unaffected, which is why a
workweave still shows nothing wrong. `path` is the member's path, or `(project)`
for the project repo, and `absolute_path` the clone.

A process that inherits a linked checkout's git directory in its environment, as
a git hook's children do, and runs `git init --bare` with no directory argument,
writes the record into the clone every checkout shares. So does `git config
core.bare true` run inside a checkout.

**What to do:** `rwv doctor --fix` records that the clone has a working copy
(`core.bare = false`) and changes nothing else. Every verb that stops on it
names the clone and this fix.

### `projects-dir-unreadable`

**Error. Report-only.** The `projects/` directory exists but could not be
listed — a permissions problem, most plausibly. Every project under it is
invisible to this scan, and without this finding that reads exactly like a
workspace that genuinely has none: a broken registry and an empty one would
otherwise print the same "clean" result. A `projects/` that does not exist
yet (before the first `rwv member add`) is a different, unremarkable state and does
not raise this.

**What to do:** the `error` field carries what the filesystem said. Fix the
permissions (or whatever is blocking the listing) and re-run `rwv doctor`.

### `abandoned-trash`

**Warning. Auto-fixable.** A `.rwv-trash` directory holds trees a removal was
cut short in. A verb that removes a member clone or a workweave moves the tree
into a `.rwv-trash` directory beside it (in the same parent, so the move never
crosses a filesystem) and deletes it there, so a kill during the delete leaves
the tree gone from its path rather than half there; what is left in the trash
is already out of the weave, and nothing reads it. Each is reported with the
paths its trees were moved from.

Where the trash cannot be made (a parent that cannot be written to), the tree
is deleted where it stands, and the verb says so.

**What to do:** `rwv doctor --fix` deletes those trees. The removal
run again, and the next removal beside it, delete them too. A file of yours in that
directory stays, and the directory with it; where it is in a workweave, the removal of
the workweave refuses over it as over any other file there.

### `interrupted-clone`

**Warning. Report-only.** A folder `.rwv-brought-<pid>-<random>` holds what a command
had brought when it was cut short. `rwv clone`, `rwv member add` and `rwv update` clone
into such a folder, beside the place the clone is to have, and `rwv init` makes the
project in one; what is whole moves to its place from there. Ctrl-C or a kill leaves the
folder, with a part of a clone or a whole one in it. No command reads it, and the same
command starts over. While the command still runs, its folder is no finding. One with
no file in it isn't either: the next command that clones there removes it.

**What to do:** run the command that was cut short again, if you still want what it was to
bring. Then remove the folder with the line that the finding ends with. `rwv doctor
--fix` leaves it. The finding carries `absolute_path` and `bytes`, the size of all files
in it.

### `projectless-dir`

**Warning. Auto-fixable.** `--fix` removes only an empty one. A directory under `projects/` with no `rwv.toml` anywhere below it. A project is a directory under `projects/` that holds an
`rwv.toml`, named by its path relative to `projects/`, so this directory is
not one and contains none — nothing enumerates it, and no verb can act on it.

The finding exists because the silence is the problem. A directory made by
hand ahead of its manifest, or left behind by a clone that failed before one
was written, sits in the tree looking like a project and is absent from every
listing rwv prints. A directory that only *holds* projects — `projects/acme/`
above `projects/acme/web-app/` — is not reported: it has a manifest below it,
which is what makes it a namespace rather than a stray.

**What to do:** an empty directory holds nothing: `rwv doctor --fix` removes it.
One that holds something is reported with its entry count and first names, and
is left. If it is a repository, `rwv init <project> --history
<linear|merge|ff-only> --adopt-project-repo` makes it the project and `rwv
member add --adopt <path> --role <role>` declares each member it lists;
otherwise move what you want out, remove the directory, and `rwv init <project>
--history <linear|merge|ff-only>` makes the project. A bare `rwv init` mints the
directory, and refuses one that is already there. The finding carries
`entry_count` and `first_entries`.

### `unnameable-project`

**Warning. Report-only.** A directory under `projects/` that holds an
`rwv.toml`, whose path relative to `projects/` is not a name rwv accepts. The
`derived` field carries that path and `error` says which rule refused it —
`--` or a leading/trailing `-` (ambiguous against the `--` that joins project
to workweave in a branch or workweave directory name), a `+` (what rwv writes
in place of `/` when a project name has to be one path segment), or a git
ref-name rule.

The project is on disk and no verb can address it: every one of them takes the
name through the validator first, so `rwv activate`, `rwv workweave` and
`--project` all refuse it. Reported whatever `--project` narrows the run to,
since a name the validator refuses can never equal the scope.

The character policy behind the refusal is documented in
[formats.md — Names, and the characters they exclude](formats.md#names-and-the-characters-they-exclude).

**What to do:** rename the directory to a name that validates. Nothing inside
it needs to change — the name is the weave's, not the project repo's.

### `missing-lock-merge-driver`

A project repo's lock merge driver is not set up as this release sets it up: the checked-out branch's committed attribute line for `rwv.lock` is absent, or the clone's config does not define the driver's command.

**Why.** A merge rwv does not make merges `rwv.lock` through the lock merge driver: pins merge three-way, and a merge the driver cannot settle is left conflicted with both pins marked. Without the attribute line git merges the lock as text; without the config it falls back to text, or fails into a conflict. Every verb that writes the project repo or its lock refuses until `rwv doctor --fix` sets it up, and `rwv doctor` reports it instead. The driver an earlier release set up, which kept one side of every lock merge, is `unmigrated`, not this kind.

**States.** A verb that judges a repo in one of these prints `rwv <verb>: <repo>: missing-lock-merge-driver <state>`, with what the state lists beneath it, and refuses unless its row below says it completes.

| State | Means | Refused by |
|---|---|---|
| `attribute absent` | as of the checked-out commit `rwv.lock` is not assigned the `rwv-lock` merge driver, so a merge rwv does not make merges the lock as text | every verb that writes the project repo or its lock: `rwv lock`, `rwv sync`, `rwv pull`, `rwv cherry-pick` and `rwv update --remote`, before it writes anything; `rwv land`, before it writes anything, here and in the project checkout it composes onto; the `rwv member` and `rwv integration` verbs, every `rwv branch` verb but `list`, and `rwv workweave create`, `delete`, `set-link`, `set-copy` and `set-disposable`; `rwv doctor` reports it instead |
| `config absent` | the clone's config does not define the lock merge driver's command, so git merges the lock as text | every verb that writes the project repo or its lock: `rwv lock`, `rwv sync`, `rwv pull`, `rwv cherry-pick` and `rwv update --remote`, before it writes anything; `rwv land`, before it writes anything, here and in the project checkout it composes onto; the `rwv member` and `rwv integration` verbs, every `rwv branch` verb but `list`, and `rwv workweave create`, `delete`, `set-link`, `set-copy` and `set-disposable`; `rwv doctor` reports it instead |

**Choices.** Each state's choices print under `choices:` in this order, with a directory named where a choice does not run where the verb did. A state with no row here prints none.

| State | Choice | Spelled | Where | Keeps work because |
|---|---|---|---|---|
| `attribute absent` | set up the lock merge driver: rewrite the attribute line, committing only that, and replace the config | `rwv doctor --fix` | the checkout | commits only the rewritten line; other edits stay uncommitted |
| `config absent` | set up the lock merge driver: rewrite the attribute line, committing only that, and replace the config | `rwv doctor --fix` | the checkout | commits only the rewritten line; other edits stay uncommitted |

**Where this sits.** [Lock as derived](../explanation/joints/lock-as-derived.md); [Upgrade rwv](../how-to/upgrade-rwv.md).

#### `attribute-absent`

**Warning. Auto-fixable.** As of the checked-out commit, `rwv.lock` is not assigned the `rwv-lock` merge driver (the `.gitattributes` line `rwv.lock merge=rwv-lock`, or another line or attribute source outranking it), so a merge rwv does not make merges the lock as text.

**What to do:** `rwv doctor --fix`, run in the project's checkout. It puts the line last in the working file and in the checked-out commit's file and commits only that line; an attribute source outside the file that still outranks it is named and left for you to remove; any other edit to `.gitattributes` stays uncommitted, and anything else marked for the next commit stays marked. It declines, changing nothing, while a merge, rebase or cherry-pick is in progress in the project repo. Another branch carries its own file and is migrated where it is checked out.

#### `config-absent`

**Warning. Auto-fixable.** The clone's config does not define `merge.rwv-lock.driver`. Config does not travel with a clone, so a clone rwv did not make has none; every workweave shares its clone's.

**What to do:** `rwv doctor --fix`. It sets `merge.rwv-lock.driver` to the command that runs `rwv lock --merge-driver`, which git runs by finding `rwv` on `PATH`, and `git merge-file` where that did not run; a configuration scope that outranks the clone's own and defines it otherwise is named and left for you to remove. A definition an earlier release wrote is `unmigrated` `lock-driver`, which `rwv doctor --migrate` replaces.

### `lock-merge-driver-unreadable`

**Warning. Report-only.** Reading the project repo's lock merge driver setup —
the checked-out commit's `.gitattributes` or the clone's config — failed, so it
is neither confirmed nor reported missing.

**What to do:** the `error` field carries what git said. Once it reads, re-run
`rwv doctor` to get the real answer.

### `phantom-merge-driver`

**Warning. Report-only.** A `.gitattributes` line assigns an `rwv-`-prefixed
merge driver that rwv does not define. git resolves `merge=<name>` through
`merge.<name>.driver` config and falls back to an ordinary textual three-way
merge, silently, when nothing defines the name. The line reads like a working
declaration and does nothing.

The `rwv-` prefix is what makes this diagnosable rather than presumptuous:
that namespace is rwv's, so a name inside it that rwv does not define is one
nothing will ever define.

**What to do:** correct the driver name, or define the driver in git config.

### `stale-branch-record`

**Warning. Auto-fixable.** The project records how each of the listed `branches`
lands, and the branch exists no more: not in the project repo, on no remote as last
fetched, and no workspace of this machine is on it. A branch deleted with git, or one
a colleague's delete took from the remote, leaves its record behind. A record named
`a` stands in the way of recording `a/b`.

**What to do:** `rwv doctor --fix` drops the records and names each. `rwv branch
delete <branch>` drops one. `rwv push` publishes the drop.

---

## Weave identity and the workweave registry

### `dangling-active-project`

**Error. Auto-fixable.** `.rwv-active` names a project whose
`projects/<name>/` directory is not on disk. Every verb that reads the active
project would fail with a confusing downstream error.

**What to do:** `rwv doctor --fix` clears the pointer.

### `unreadable-active-project`

**Error. Auto-fixable.** `.rwv-active` is empty, cannot be read, or holds text
that is not a project name. rwv never writes such a file, so it selects
nothing: a verb that would take its project from the pointer refuses with this
token rather than act as if no project were selected, and a
`rwv clone` into a directory holding one refuses before it clones. `rwv doctor`
runs with no project selected, so it can report the file. Verbs that do not
select a project (`rwv activate`, `abort`, `resolve`, `-w` addressing) are not
affected, and neither is a verb given `--project`.

**What to do:** `rwv activate <project>` replaces the file with a selection, or
`rwv doctor --fix` removes it.

### `weave-root-identity-conflict`

**Error.** A weave root carries both `.rwv-active` and `.rwv-workweave`. The
two files name the same fact — which project this tree belongs to — and are
mutually exclusive by design: a primary root carries the pointer, a workweave
root carries the marker. A tree holding both holds two copies of its own
identity with nothing keeping them in agreement.

Fixability turns on evidence held *outside* the tree, because the two files
are themselves the ambiguity. Primary-ness has no independent signature: a
primary root and a workweave root both hold `projects/` and registry
directories. The workweave index the primary's project clone keeps is the
outside witness — it is written only by `rwv workweave create` and records the
absolute path of every workweave it made, so a tree the index names is a
workweave on the authority of a file that tree does not contain and could not
have forged by being copied.

#### `registered-workweave`

**Auto-fixable.** The marker names this workspace's primary, and that
primary's registry records this exact directory. The tree is a workweave, so
`.rwv-active` is the redundant copy.

**What to do:** `rwv doctor --fix` deletes the pointer and leaves the marker.

#### `marker-unverifiable`

**Report-only.** The marker itself cannot witness what it claims: it is
unreadable, one an earlier release wrote that `rwv doctor --migrate` has yet to
migrate (JSON with no `name` field), or names a `primary:` that verifies as no
workspace at all. A marker that
cannot prove its own claim cannot prove which of the two files is the stray
either.

**What to do:** repair the marker first — `rwv doctor --migrate` migrates an
earlier release's; an unreadable or dangling one needs a hand edit — then re-run `rwv
doctor` to classify the pointer against the repaired marker. Never
auto-fixed: `--fix` does not touch `.rwv-active` here.

#### `unwitnessed`

**Report-only.** The marker parses and verifies, but nothing outside the tree
settles which file is the stray: it names a different primary, or names this
primary but no registry entry points back here. The most likely cause of the
last shape is a workweave copied out of band with `cp -r` — the copy carries
both files, and the registry still names only the original.

**What to do:** decide which file is the stray and delete it yourself.
Deleting either one automatically would be a guess, and the wrong guess
destroys operator state: the marker carries `primary` and `parent` values that
exist nowhere else.

### `unmigrated`

State an earlier release wrote, which this release does not read until `rwv doctor --migrate` has migrated it. Every site in the part of the weave the run reads is reported: a bare run reads the active project in the workspace it runs in, `--all` the weave. Each sub-kind is an arm of [the migration reference](./migrations.md); `below-floor` is state older than any arm migrates.

**What to do:** run `rwv doctor --migrate`. It runs from the primary or from inside any workweave, and `rwv doctor --fix` never runs it. A place it cannot migrate by itself it prints as `[withheld]` or `[choice]` with the line that settles it, or what to put right: do that, then run `--migrate` again. Among the lines are the adoption of a `marker-name` marker no index records, the discard of an `op-record-schema` record or lease, which everything else waits for, and the `branch set-history` value of `history-unset`. `below-floor` is refused by `--migrate`, which writes nothing while it stands: run the bridge line the finding names with that release first.

#### `marker-name`

**Error. Migrated by `rwv doctor --migrate`.** A `.rwv-workweave` marker written as JSON with `primary`, `project` and `parent` and no `name`. See [`marker-name`](./migrations.md#marker-name).

#### `index-path`

**Error. Migrated by `rwv doctor --migrate`.** A project's workweave index at `projects/<project>/.rwv-workweave-index`, inside the project checkout. See [`index-path`](./migrations.md#index-path).

#### `op-record-schema`

**Error. Migrated by `rwv doctor --migrate`.** A `.rwv-op` operation record, or an `.rwv-op-lease`, that an earlier release wrote: a record with no schema or in schema 8, 9, 10 or 11, a lease with no schema or in schema 1. See [`op-record-schema`](./migrations.md#op-record-schema).

#### `member-keys`

**Error. Migrated by `rwv doctor --migrate`.** A member entry of `rwv.toml` that names `version` where `branch` is now expected, or `submodules` where `recurse-submodules` is. See [`member-keys`](./migrations.md#member-keys).

#### `discard-unrecognized`

**Error. Migrated by `rwv doctor --migrate`.** A `discard-unrecognized` key in the `[workweave]` table of `rwv.toml`, and any `ignore-if-unknown` entry that names it. See [`discard-unrecognized`](./migrations.md#discard-unrecognized).

#### `gita-integration`

**Error. Migrated by `rwv doctor --migrate`.** A table `[integrations.gita]` in `rwv.toml`, on or off, for an integration rwv no longer has. See [`gita-integration`](./migrations.md#gita-integration).

#### `lock-driver`

**Error. Migrated by `rwv doctor --migrate`.** `.gitattributes` assigns `rwv.lock` `merge=rwv-ours`, or the clone's config defines `merge.rwv-ours` for it, or defines `merge.rwv-lock.driver` as another command than this release's. See [`lock-driver`](./migrations.md#lock-driver).

#### `starting-state-refs`

**Error. Migrated by `rwv doctor --migrate`.** A starting-state ref in rwv's `pre-abort` namespace, or one in its `pre-op` namespace with nothing below the operation's key, in a project's store or a member's. See [`starting-state-refs`](./migrations.md#starting-state-refs).

#### `branch-records`

**Error. Migrated by `rwv doctor --migrate`.** A branch that a workspace of the weave stands on, and that holds no record of how it lands: the branch each project's primary checkout stands on, or the branch of a workweave its project's index records. See [`branch-records`](./migrations.md#branch-records).

#### `digests-format`

**Error. Migrated by `rwv doctor --migrate`.** A project's `.rwv-owned-digests`, in a workspace's project directory, that records which generated files rwv accepted and not what rwv last wrote: it has no `last-wrote` field. See [`digests-format`](./migrations.md#digests-format).

#### `history-unset`

**Error. Migrated by `rwv doctor --migrate`.** A branch that other branches land into, checked out in a workspace whose `rwv.toml` gives no top-level `history`. See [`history-unset`](./migrations.md#history-unset).

#### `below-floor`

**Error. Report-only.** A retired name an earlier release wrote, older than rwv 0.25.0. The finding names the release that migrates it and the line to run there; then install this release again and run `rwv doctor --migrate`. See [the migration reference](./migrations.md).

### `unreadable-holder`

**Warning. Report-only by default.** A workspace that may hold an operation
cannot be read, so whether that operation stands cannot be told: a project's
workweave index does not parse; the directory an index records for a
workweave, or one a checkout of a project clone is registered in, or the owner
a lease or landing claim names, is not there (a volume not mounted, a rename
in progress, a directory removed by hand); or a workweave's `.rwv-op` names no
operation this rwv reads. The workspaces `rwv doctor` asks are the primary,
every workweave an index records, and every workspace a checkout of a project
clone is registered in, wherever it runs. While one cannot be read, `--fix`
drops no starting state that no readable record claims, prunes no registration of a
checkout in it, and removes no lease and releases no landing claim it may own;
`withholds` in `--json` says whether starting states are kept for it. The finding
names the workspace and prints the line that ends the doubt.

**What to do:** bring the directory back, and the next `rwv doctor` reads it.
Otherwise run the line the finding prints:

| Cannot be read | Line |
|---|---|
| the index | `rwv -C <primary> doctor --fix` rebuilds it |
| a recorded workweave's directory | `rwv -C <primary> workweave delete <name> --project <project>`, which also releases the lease and landing claims that workweave owns |
| a directory no index records: a registered checkout's, or a lease's or claim's owner | `rwv -C <primary> doctor --fix --forget-gone-workspace <dir>` |
| a record naming no operation | `rwv -C <workweave> abort --discard-unreadable-record` |

`--forget-gone-workspace <dir>` gives up whatever an operation that may still
run in `<dir>` holds: it releases every registration of a checkout under
`<dir>`, with an operation stopped in it too, the lease each workspace holds for an
operation `<dir>` owns, and the landing claims `<dir>` owns, then runs the fix. What
was staged in such a checkout, and each commit only its registration holds, is in a
restore point first. A locked registration, one with commits of a submodule that
nothing else has and one that does not read refuse the run
([`record-held`](#record-held)) before it releases anything. It refuses a path
that is there, and one at or under which an index records a workweave, naming
each with its `workweave delete`. A path nothing is registered, leased or
claimed under releases nothing, and the run says so.

### `unreadable-owned-state`

**Error. Report-only.** A `.rwv-owned-digests` that exists and does not
parse: a corrupt file, or one an earlier release wrote in a format this one
does not read. It is rwv's record of the generations it accepted for the
project, and what rwv decides from it is whether a generated file holds an
edit of yours: `managed-file-drift` compares a generated file against the
content rwv last accepted, `derived-state-stale` compares a generation's
recorded inputs against the checkout, and the verbs that surface, generate or
carry the project's files decide from it what they may overwrite.

Every verb that decides from the record refuses with this kind until it is
rebuilt, naming `rwv materialize`. The two checks do not run, and this finding
is what says so.

A record that names a field or a value this rwv does not know beside the
fields it does was written by a newer rwv. It refuses the same way, naming the
field and the upgrade instead, and neither `rwv materialize` nor `rwv
activate` rebuilds it: that would discard what the newer rwv recorded. Run the
newer rwv.

An **absent** record is not this finding and is not a problem: a weave that has
never run a generator has nothing to attest, and a file it has never stamped
has no entry.

**What to do:** run `rwv materialize` in the workspace that presents the
project. It empties the record, saying so, re-derives the project's generated
files, and names each one it records: the old record is what would have told
an edit of yours from rwv's own generation, so a generated file you edited is
recorded as rwv's from then on. To drop such an edit, remove the file and run
`rwv materialize` again, which regenerates it from its inputs. Where another
project is presented, `rwv activate <project>` rebuilds the record the same
way as it presents the project.

`--fix` does not do it for you: rebuilding the record attests what is on disk
at that moment, and what was accepted before is exactly what has been lost. If
the current content matters, inspect it before you re-derive.

### `unreadable-workweave-index`

A workweave index that exists and does not read, in the project clone's shared
directory. Everything derived from it is
unevaluated: the recorded placements. Every verb that reads it, which is every
verb run in one of the project's workweaves, refuses with this kind.

While the index cannot be read, `unregistered-workweave` and
`stale-registry-entry` are suppressed for the project because attempting to
adopt or prune against an unreadable index would fail on the same error.

#### `rebuildable`

**Error. Auto-fixable.** The index does not parse: a corrupt file. The refusal
names `rwv -C <primary> doctor --fix`.

**What to do:** `rwv doctor --fix`, run in the primary or in any of the
project's workweaves, rebuilds the index from what the workweaves on disk
record: each checkout the project clone links, wherever its directory is,
sits in a workweave whose `.rwv-workweave` marker holds its project, name and
parent. A workweave without such a marker is not listed. While a marker the
rebuild would read was written by a newer rwv, the rebuild refuses, naming it
and the upgrade, rather than drop that workweave. The fix names the default basedir new workweaves will be created in and, for
each other directory the existing workweaves stand in, prints `rwv -C
<primary> workweave set-default-create-basedir <dir> --project <project>`,
which records it.

#### `newer`

**Error. Report-only.** The index names a field or a value this rwv does not
know: a newer rwv wrote it. The finding and the refusal name the field and say
to upgrade.

**What to do:** run the newer rwv. `--fix` leaves the index as it is: a
rebuild would discard the basedir and whatever the newer rwv recorded beside
each workweave.

### `workweave-tree-integrity`

Anomalies in the `.rwv-workweave` marker tree and the registry that records
it. The registry is advisory rather than authoritative, and this finding
surfaces divergence between the registry and on-disk state.

#### `dangling-parent`

**Warning. Auto-fixable.** The marker's `parent:` path no longer exists — the
parent was retired or deleted out of band while this child remained. The
normal retire and delete paths adopt children before the parent is destroyed,
so this only arises off the happy path.

**What to do:** `rwv doctor --fix` re-points `parent` at primary, which always
exists. Branch names are left untouched.

#### `parent-chain-anomaly`

**Warning. Report-only.** A cycle, a parent equal to self, or a parent marker
whose project differs from this workweave's. Cannot arise from
`rwv workweave create`; can arise from hand-edited markers or directory
copies.

**What to do:** correct the marker by hand.

#### `unregistered-dir`

**Warning. Report-only.** A directory under `.workweaves/` with no
`.rwv-workweave` marker at all — an orphan of a failed create, a manually
placed directory, or the remnant of a deleted workweave.

**What to do:** inspect and remove it, or add a marker if it should be a
workweave.

#### `unregistered-workweave`

**Warning. Auto-fixable.** A marker-bearing directory whose `(project, name)`
is not recorded in that project's workweave index. The workweave exists on disk
but the project clone does not know about it.

**What to do:** `rwv doctor --fix` adopts the entry, with the parent its
marker records. Read paths (`list`, `delete`) do not adopt on the fly —
adoption is an operator decision, so it happens where you asked for it. A verb
run from inside the workweave lists it again on its own when its marker and its
project checkout's link to the project clone agree.

**Scope.** The scan reads each checkout the project clone links, wherever its
directory is (`rwv workweave create <name> --dir <path>` included), and each
directory in the containers each project records. The name adopted is the one
the workweave's marker holds.

#### `stale-registry-entry`

**Warning. Auto-fixable.** A registered workweave whose recorded path is not a
valid workweave: missing directory, missing or unreadable marker, a marker that
names another primary or project or a different parent than the entry records.
This covers both "deleted out of band with the registry left behind" and "the
marker was lost or edited". So is one recorded at the directory of another
workweave, and one in whose place a link stands that leads to something else.

**What to do:** `rwv doctor --fix`. Where the weave root moved, so that the
marker names a root that is gone, `--fix` first carries each workweave the
entry records: it reattaches the workweave's checkouts to the clones that
register them, records the directory and root where they now stand, writes the
marker again, and rewrites the paths an operation record or lease names under
the old root. The workweave directory is found at the recorded path, or at the
same place relative to the moved root or to the directory beside it. The `file://` urls of members and of the project's records remote that lie
under the old root are re-pointed to the new one, and one outside it is named
and left. A root that
still exists as a weave is another workspace, and its workweaves are left
alone. Where the directory is still a worktree of
the project clone, it writes the marker again from the entry and the worktree
relation (`primary`, `project` and the `parent` the entry keeps). Where nothing
the entry names is left, it removes the entry. Of two workweaves recorded at one
directory, it keeps the entry of the one the marker names, and records the other
where the project's or a member's clone registers a checkout on its branch, or
removes its entry where none does; no branch, checkout or marker changes. Behind
a link it changes nothing: take the link away first. A missing directory the project
clone still registers a worktree inside is not reported here: its registrations
are [`workweave-directory-gone`](#workweave-directory-gone), and the entry stays
with them. A verb that does not destroy
the workweave, run from inside it, restores the marker the same way and says
so; `rwv workweave delete` and `rwv land --retire` refuse instead, naming
`rwv doctor --fix`.

#### `foreign-primary`

**Warning. Report-only.** The marker's `primary:` path neither matches the
workspace this scan started from nor resolves to any workspace — for example
a workweave copied to another machine whose marker still holds the origin
machine's absolute path.

**What to do:** if this weave root moved, `rwv doctor --fix` from the new root
carries the workweave, when the primary's index records it; see
[`stale-registry-entry`](#stale-registry-entry). A copy on another machine
cannot stand on its own, since a workweave's checkouts are linked to the stores
its primary holds: copy out the files you need and remove it, and for a weave of
your own run `rwv clone` with the project's url in an empty directory.

#### `foreign-primary-other-workspace`

**Warning. Report-only.** The marker's `primary:` resolves to a different but
perfectly valid weave root — the normal shape when several weaves share
one workweave container. It is not a defect in this workweave, so it is the
one finding excluded from the text report; every sibling weave's doctor would
otherwise repeat this about every other sibling. It is still enumerated under
`--json`.

**What to do:** nothing.

#### `unreadable-marker`

**Warning. Report-only.** A `.rwv-workweave` marker that parses as neither
current JSON nor a shape `rwv doctor --migrate` migrates: YAML, JSON that names
a primary, a project and a parent but no workweave and that no workweave index
records one for (its line is `rwv -C <parent> workweave create <name> --project
<project> --dir <dir>`), or JSON naming a field or a value this rwv does not
know. The first is hand-corruption or a truncated write. The last was written by a
newer rwv: the message names the field and says to upgrade, every verb run in
that workweave refuses as `unreadable-marker`, and nothing restores the marker
from the index.

**What to do:** for a newer rwv's marker, run the newer rwv. Otherwise the
finding message names what to write by hand. There is
nothing here to guess a repair from, so `--fix` leaves the file untouched. A
tree whose checkouts are stores of their own is adopted as a standalone weave
by deleting the marker. A workweave tree cannot be: its checkouts are linked
to the stores of the weave it belongs to, so repair the marker by hand, or copy
out the files you need and run `rwv clone` with the project's url in an empty
directory for a weave of your own.

#### `misnamed-dir`

**Warning. Report-only.** A marker-bearing workweave directory whose basename
disagrees with its records: it does not spell `{marker project}--{name}`,
where the name is the one the project's registry records for this path. Only a
hand-rename produces this — `rwv workweave create` derives the directory name
from the same pair it writes into the marker and the registry.

Identity is by record, so the scans keep working from the records — a renamed
directory keeps its recorded branch expectation and its project scope. What
this finding reports is that the directory's name now lies about those
records, which misleads operators and collides with any future workweave
whose records genuinely mint this basename. Where no registry entry names the
path there is no recorded name to disagree with, and the question narrows to
whether the basename is one the marker's project could have rendered at all;
the scans name the workweave by its marker either way.

**What to do:** rename the directory to the name the finding reports (the
checkouts inside were registered under the recorded name, so restoring it
also restores their worktree back-pointers). When no record pins the intended
name, rename it to the `<project>--<name>` you intend, or remove the
directory. Never auto-fixed: a directory rename under live checkouts is not
rwv's to perform, and in the unrecoverable case the target is not derivable.

#### `project-checkout-gone`

**Warning. Auto-fixable.** A registered workweave whose project checkout, `projects/<project>`
in it, is gone. Somebody deleted that directory. The members' checkouts and
every other file stand, and the project's repository still records which commit and branch
the checkout was on and what was staged there. Until the checkout is back, the verbs that
read the project's `rwv.toml` there fail.

**What to do:** `rwv doctor --fix` brings the checkout back from that record as it brings
back a member's ([`missing`](#missing)). Without a record it makes the checkout on the
workweave's branch, as last committed; where that branch is gone too, the finding stays, and
`rwv workweave delete` removes the workweave. A record that is locked or does not read
stays, and so does the finding ([`record-held`](#record-held)). While there is a record that reads, that
delete refuses and names the commands that bring the checkout back, except where a stopped
operation is what it ends: then the record goes, and what only it holds.

#### `duplicate-name`

**Warning. Report-only.** The markers of more than one directory claim one
workweave name, as a hand-copied or hand-edited marker leaves. The finding
lists every claimant. Until one claim stands, `rwv doctor --fix` adopts none of
them over the entry the index holds, the index rebuild lists none of them, a
command run inside one does not record it, and `rwv workweave delete <name>`
refuses as `registry-path-disagreement`, deleting nothing.

**What to do:** a claimant that is a copy of the workweave (its project checkout
is recorded in the original, which still stands) is named as one, with the
changed and untracked paths its checkouts report. rwv never removes it: the
finding names the folder, to delete once you need nothing in it, files git
ignores included, and the original stays whole. For every other claimant but the one the
index records, the finding prints the command that names it otherwise:

```bash
rwv -C <parent> workweave create <other-name> --project <project> --dir <claimant>
```

It writes the new name into that marker and records the workweave, changing
nothing else there.

#### `nested-workweave-dir`

**Warning. Report-only.** A recorded workweave whose directory sits *below* a
workweave container instead of directly in it: a multi-segment project name
rendered with its `/` intact, as `chatly/web-app` plus `wtest` at
`<container>/chatly/web-app--wtest`, which leaves `chatly` behind as a
directory the container scan reads as a stray. rwv writes that `/` as `+`
(`<container>/chatly+web-app--wtest`), and this finding names the
single-segment directory the records spell.

The container scan reads a container's immediate children, so nothing else in
`workweave-tree-integrity` sees such a directory at all. This finding is
emitted from the registry, which records the path.

**What to do:** retire this workweave and create it again. Never auto-fixed,
and the repair is not a rename: the move crosses a directory boundary, which
invalidates the worktree back-pointers of every checkout inside it and the
recorded path that found it. Workweaves are ephemeral by design — rwv does not
migrate a live one in place.

### `workweave-drift`

A workspace's checkouts disagree with its member list: a workweave has no
worktree for a member its `rwv.lock` pins, or a checkout remains, in a
workweave or in the primary, for a member the manifest no longer lists. Every
member of a workweave, whatever its `role`, is a worktree of the canonical
clone on the workweave's ephemeral branch. Doctor checks the workspace it runs
in; from the primary, also every workweave of the projects in scope.

A symlink at a member's slot, dangling or not, is no worktree, and stays: rwv
neither removes it nor writes to what it leads to ([`link-in-place`](#link-in-place)).

While a workweave records an operation in progress, a member it has no
worktree for is not reported, here or as
[`dangling-reference`](#dangling-reference), and `--fix` makes none: the
operation's `--continue` places it.

A checkout whose worktree link names a git directory that is not there also
counts as no worktree: git cannot open it, though its files stand. Doctor
reports it as such, never as live edits.

Every repair here gives the member back through what the canonical clone
still holds for it, and moves or deletes no branch:

- a registration of the checkout: only the link is rewritten, so HEAD, index
  and files are as they were;
- the workweave's branch: the worktree is put on it at its own tip, which may
  hold commits `rwv.lock` does not;
- neither: the branch is created at the revision `rwv.lock` pins, and `--fix`
  says so.

A registration that does not bring the checkout back is dropped first, with what only
it holds in a restore point. One that is locked, holds a stopped operation or does not
read stays, and the member stays without a checkout until that ends, as the output
says ([`record-held`](#record-held)). `rwv update` run in the workweave takes the same
path, goes on with the other members, and exits 3. So does `rwv member add`.

`rwv workweave create` asks the same of every registration in the place of a checkout it
is to make. Where one stays, it refuses with this token before it writes anything.

**As a refusal.** `rwv land` refuses with this token, writing nothing, when a
member's checkout is gone from the workspace it runs in and the feature holds
a commit of that member that has not landed. The refusal names each such member,
the commit, and `rwv update`, after which `rwv land` lands it. `rwv workweave
delete` and `rwv land --retire` refuse with it when one checkout's folder is gone while
the workweave stands, and the clone still has something for it: the refusal prints
the line that brings the folder back, and the one that keeps what the clone's record holds
as a restore point and drops the record.

#### `missing`

**Error. Auto-fixable.** Nothing is at the member's slot.
The canonical clone holds a record of the
checkout, the workweave's branch or the revision `rwv.lock` pins.

**What to do:** `rwv doctor --fix`, or `rwv update` in the workweave. Where the
checkout's directory was deleted by hand, the canonical clone still records the
commit and branch it was on and what was staged there: the checkout comes back
from that record, its submodules and a stopped rebase or merge with it. Edits
that were not staged went with the directory. Where its branch has moved or was
deleted since, and the checkout held more than the branch does, it comes back
detached at the commit it was on. Without a record, the checkout is
made on the workweave's branch at its own tip, or at the pinned revision where
the branch is gone. No network is involved. Where two of its names differ only in case and the
disk holds them as one, the checkout has the file of one and shows the other as
changed, as after a checkout by git. Where its files cannot be written, the line gives
git's reason and the two commands that give the folder back with what was staged.

While that record reads, `rwv workweave delete` and `rwv land --retire` refuse
(`workweave-drift`) before they remove anything, and name the commands that bring the
checkout back. A record that does not read is dropped with the workweave. So is that
of any checkout where the workweave's whole folder is gone, or where the project's
checkout is gone too and a stopped operation is what the delete ends.

#### `missing-unfetched`

**Error. Report-only.** Nothing is at the member's slot, and the canonical clone holds neither the workweave's branch nor the pinned revision, or is not
on disk.

**What to do:** `rwv update` run in the workweave fetches the pinned revision
into the canonical clone, cloning the canonical clone first where it is not on
disk, and creates the worktree. It moves no branch of the primary's. Doctor
never fetches.

#### `link-in-place`

**Error. Report-only.** A symlink stands at the member's slot, where a worktree
goes, whether it leads somewhere or dangles.

**What to do:** move the link out of the workweave, or delete it, then run
`rwv update` in the workweave, which makes the checkout. Until then `rwv update` goes
on with the other members and exits 3, `rwv member add` lists and commits
the member and exits 3, and a verb that has to move the member refuses. What the
link leads to is never written to.

#### `dangling-link`

**Error. Auto-fixable.** A checkout stands at the member's slot, but its link
to the canonical clone names a git directory that is not there: the canonical
clone was cloned again, or its registration was removed. The canonical clone
holds its registration of the checkout, the workweave's branch, or the pinned
revision.

**What to do:** `rwv doctor --fix` relinks the checkout, from the workweave or
from the primary weave, keeping every file in place. Where it is put on the
branch rather than through a surviving registration, the index is read from the
branch tip, so files that differ from it read as edits.

#### `dangling-link-unfetched`

**Error. Report-only by default.** As `dangling-link`,
and the canonical clone holds neither its registration of the checkout, the
workweave's branch nor the pinned revision.

**What to do:** if the pinned revision is on the remote, run
`rwv update --project <project>` at the primary weave, then `rwv doctor --fix`,
which relinks the checkout onto it. If it is in no clone — the workweave
committed it and the clone holding it was deleted before it was pushed —
`rwv doctor --fix --abandon-lost-pins <checkout>`, with the checkout's path as
the finding prints it, relinks that checkout onto the
workweave's branch created at the canonical clone's HEAD. Whether the commits
are really gone is a judgment about each checkout, so the flag names one and
has no form that applies to every finding; a path that is none of the run's
findings refuses. Every file stays, so
the lost commits' changes stand as edits against that HEAD; commit them and
run `rwv lock` in the workweave. A canonical clone that is not
on disk at all is reported as
[`missing-canonical-clone`](#missing-canonical-clone) instead.

#### `extra`

**Warning. Report-only.** A checkout remains for a path `rwv.lock` names and
`rwv.toml` no longer does: a member removed by hand. Doctor reports it in its
default scope, from the primary (the canonical clone, with no `workweave`) and
from each workweave (that workweave's worktree). A clone another project's
manifest still lists is not a leftover, and a path neither file names raises
nothing here; `--all` reports such a clone as
[`orphaned-clone`](#orphaned-clone). `--fix` never deletes it.

**What to do:** `rwv member remove <path> --delete` deletes the checkout, keeping the
guards that refuse a dirty tree, unpushed commits or a clone another project
uses. `rwv member add <url>` keeps it as a member again.

### `member-permissions`

**Warning. Auto-fixable.** A member checkout whose tracked regular files do
not hold the permissions its role asks for: a `reference` member's files carry
no write bit, and every other member's are writable by their owner. The two
sub-kinds share that disposition and differ only in which way the files
disagree: `writable-reference` (a `reference` member has writable tracked
files) and `read-only-member` (a member of another role has read-only ones).
`files` counts them. Doctor checks the members of the workspace it runs in,
and from the primary also those of every registered workweave in scope. A
canonical clone in the primary that several projects list is checked against
the role its files hold for all of them (see
[`role-disagreement`](#role-disagreement)), so every project scope agrees on
it.

Only tracked regular files are counted or touched. A tracked symlink is never
chmod'ed, since that would change what it points at; directories keep their
write bits, so the VCS can still replace files during an update and untracked
files can still be created in a `reference` member.

Every verb that writes or moves a member's files settles them for its role,
so this finding appears after a hand edit of `role` in `rwv.toml`, a chmod by
hand, or in a weave whose `reference` members were checked out writable.

**What to do:** `rwv doctor --fix` settles the member: it removes the write
bits of a `reference` member's tracked files, and restores the owner's write
bit on another member's. A read-only file that shares its storage with
another workspace's copy is first replaced by a private copy, since write bits
belong to the file rather than to the name, and restoring them in place would
make every workspace's copy writable.

### `role-disagreement`

**Warning. Report-only.** A canonical clone in the primary that the projects
listing it disagree on: some declare it `reference`, others another role.
`roles` names every project listing it, with the role each declares, whether
or not that project is in scope. Doctor reports it from the primary, for each
clone a project in scope lists.

One clone serves every project in the primary that lists it, so its files can
hold only one set of permissions. They are read-only only when every project
listing the clone declares `reference`; otherwise they stay writable, whichever
project's verb last settled them. A project declaring `reference` therefore
gets a writable clone, and its `reference` role is not enforced there.
Workweaves are unaffected: each has its own checkout, settled for its own
project's role.

**What to do:** decide which role the clone should have and give it that role
in every project listing it, with `rwv member set-role --project <name> <repo> <role>`.
`--fix` does not choose between the projects.

### `history-disagreement`

**Warning. Report-only.** Two projects list the same member, and their live weave branches record different `history` for it.

**Why.** A member's clone is shared, so one member branch can be landed into by several projects. Each project's landings follow its own setting, so the branch takes rebased work from one project and merge commits from another, and neither project's setting describes its history. Nothing refuses: each project's setting is its own to keep, and `rwv doctor` reports the difference.

**States.** A verb that judges a repo in one of these prints `rwv <verb>: <repo>: history-disagreement <state>`, with what the state lists beneath it, and refuses unless its row below says it completes.

| State | Means | Refused by |
|---|---|---|
| `disagreement` | projects listing this member record different `history` for it on their live weave branches, each branch listed with its value | nothing refuses; `rwv doctor` reports it |

**Choices.** Each state's choices print under `choices:` in this order, with a directory named where a choice does not run where the verb did. A state with no row here prints none.

| State | Choice | Spelled | Where | Keeps work because |
|---|---|---|---|---|
| `disagreement` | C11: declare a branch for it, or keep, restore or port the entry's value | `rwv branch set-history <h> --repo <m>` | a workspace with the branch checked out | re-pins by name, restore point kept |

**Where this sits.** [Formats](./formats.md) states the `history` keys.

`histories` names every live weave branch, of every project listing the member, that records a `history` for it, with the value it records: the member's own, else the branch's top-level one. Branches of one project that differ among themselves are not reported. Doctor reports it from any workspace, for each member a project in scope lists.

**What to do:** decide which shape the member's branches take, and give every project that setting with `rwv branch set-history <h> --repo <m>` in a workspace on each branch that records another, then push it. Leaving it is allowed: each project's landings follow its own setting.

### `stale-checkout-registration`

A git worktree registration that no longer leads to a worktree.

#### `directory-gone`

**Warning. Auto-fixable.** Nothing stands at the registered path.

**What to do:** `rwv doctor --fix` drops the registration. What was staged in that
checkout, and each commit that only the registration holds, is in a restore point
first, and the output names it. To have the checkout back instead, make its
directory again, run `git worktree repair` in the repo and `git restore .` in the
directory. The checkout of a member or a project that a workweave still
lists is never reported here: [`missing`](#missing) or
[`project-checkout-gone`](#project-checkout-gone) names it, and its fix brings it
back.

#### `record-held`

**Warning. Report-only.** Nothing stands at the registered path, and the
registration is locked, or a rebase, merge, cherry-pick, revert or bisect is
stopped in it, or it holds commits of a submodule that nothing else has, or it
does not read. `--fix` leaves it as it is. The finding says which.

**What to do:** what the finding prints. A lock ends with the `git worktree
unlock` line. A stopped operation goes on once the directory is made again and
two lines have run, `git worktree repair` in the repo and `git restore --merge .`
in the directory; so do the commits of a submodule, after `git submodule update
--init`. Where a stopped operation is meant to be gone, `rwv doctor --fix
--forget-gone-workspace <path>` drops the registration, with the rest of what only
it holds in a restore point; a lock stays in its way. A registration that does not
read can be moved out of the repo, which keeps it whole.

#### `directory-stands`

**Warning. Report-only.** A directory stands at the registered path, but
without the `.git` file that links it to the repo, as when something copied
over the checkout. Its files may be your work, so `--fix` keeps the
registration and says so.

**What to do:** move the directory away, keeping whatever you need from it,
then run `rwv doctor --fix`: the finding becomes `directory-gone`, and the fix
drops the registration.

#### `directory-moved`

**Warning. Auto-fixable.** Nothing stands at the registered path, and the
checkout it registers stands in a workweave directory elsewhere, moved by hand:
a workweave directory in a workweave container, or the workspace `rwv doctor`
runs in. The finding names both paths.

**What to do:** `rwv doctor --fix` records the checkout where it stands, through
the VCS's own repair for a moved checkout, so what the registration holds of it
(the commit it is on, the changes marked for its next commit) moves with it.
The workweave is then listed under the name its marker records. A workweave
moved anywhere else is out of sight of this scan, and its registrations read as
`workweave-directory-gone`.

#### `workweave-directory-gone`

**Warning. Report-only.** Nothing stands at the registered path, which lies in
the directory a workweave of this weave is recorded at, and that directory is
gone too: the workweave was moved where no scan looks, or removed by hand. The
registration holds what the VCS keeps of the checkout (the commit it is on, the
changes marked for its next commit), so `--fix` keeps it, and keeps the
workweave's entry in the index with it. The finding names the workweave.

**What to do:** if the workweave moved, run `rwv doctor --fix` inside it, which
records each checkout where it stands, as for `directory-moved`. If it is gone,
`rwv workweave create <name> --project <project>` brings it back where it was, each
checkout on the commit and branch it was on with its staged files, and
`rwv workweave delete <name> --project <project>` drops its registrations and its
entry. What was not staged went with the folder.

#### `held-by-operation`

**Warning. Report-only.** Nothing stands at the registered path, which lies in
a workspace whose operation record or lease stands. What is left of the
checkout is what that operation's abort or `--continue` reads, so `--fix` keeps
the registration while the operation stands. A registration in a workspace
`rwv doctor` cannot read at all is kept too, and named by
[`unreadable-holder`](#unreadable-holder).

**What to do:** end the operation with its abort or `--continue`; the next
`rwv doctor --fix` judges the registration.

---

## Clone topology

### `clone-topology`

**Error.** One of the manifest's repos is on disk in a shape that breaks the
bottom tier of the stability stack: the slot at `<weave>/<repo_path>` must be a
canonical store — a full clone — and every workweave checkout
`<workweave>/<repo_path>` must be a linked workspace whose object store
resolves to that canonical store.

All four sub-kinds are invisible to every higher-tier check, which operate on
revisions and content rather than on physical object-store topology — so this
finding is the only thing that reports them. `--fix` repairs none of them: each
is a repository somebody made, and which of its places is the right one is
theirs to say. Neither [`member-permissions`](#member-permissions) nor
[`uninitialized-submodule`](#uninitialized-submodule) is reported or repaired in a
workweave where such a repository stands in a member's place.

The invariants and the reasoning are in
[Clone topology](../explanation/joints/clone-topology.md).

#### `standalone-in-workweave`

**Report-only.** A workweave's checkout of a member is a full clone instead
of a worktree of the canonical clone at `<weave>/<repo_path>`. Commits made
there land in an object store nothing else reads, and when other workweaves
link into it, the canonical store has in effect migrated into this workweave.
The canonical clone usually reports `disconnected-weave-clone` alongside it,
which clears once the checkout is back.

A member slot holding a symlink is not scanned: read through the link it is
the canonical store itself. It is reported as `workweave-drift`.

**What to do:** move the clone out of the workweave, then run `rwv doctor
--fix`, which puts the checkout there: from the canonical clone's record of the
checkout that stood there before, with its branch and what was marked for its
next commit, or else at the tip of the workweave's branch. `rwv doctor --fix`
leaves the clone as it is, whatever it holds, and exits 1 while it stands. It
writes nothing in it: no permissions of its files, no submodule.

Where checkouts of its own are linked to the clone, moving it cuts them off. The
finding then prints a `git worktree repair` line with their paths. Run it in the
clone's new place, before anything prunes git's records there, and each is linked
again with what is marked for its next commit.

Where a link below the workweave's root leads to the clone, the finding names the
link. Take the link away and leave the clone where it is.

In `--json`, `linked_checkouts` lists those checkouts, and `link` is that link or
`null`.

**As a refusal.** `rwv workweave delete` refuses with this token when a full
clone, a checkout of another clone or a link stands in a member's place, whatever
is in it. No flag waives it: move it out of the workweave, then run the line the
refusal prints. It carries `--discard-uncommitted`, since the member's own
checkout is missing then, and keeps what the member's clone still has of it as a
restore point. This entry is the one `rwv explain standalone-in-workweave`
serves.

#### `disconnected-weave-clone`

**Report-only.** The workspace at `<weave>/<repo_path>` is a full clone, but
one or more of this weave's workweave checkouts of the same repo resolve to a
*different* canonical store. The weave-path clone publishes a separate object
graph nobody syncs to; push and pull become asymmetric and silent.

**What to do:** where the other store is a workweave's full clone, reported as
`standalone-in-workweave` beside this, follow that finding and this clears with
it. Otherwise fetch any unique commits from the disconnected store
into the canonical clone at `<weave>/<repo_path>`, then recreate or re-link the
affected workweave worktrees so they resolve to `<weave>/<repo_path>`.

#### `wrong-parent-worktree`

**Report-only.** A linked worktree under `.workweaves/<workweave>/<repo_path>`
whose canonical store is not the weave canonical. Commits made there land in a
different object store than the canonical, and merged-checks across the two
answer "no" silently. That clone is not the weave's, so rwv makes no branch in it and
moves nothing there: `rwv update` and `rwv switch` leave the worktree, name that
clone and exit 3, and `rwv sync`, `rwv land` and `rwv pull` refuse
(`standalone-in-workweave`) unless it is on the member's pin, as over a full clone in its
place.

**What to do:** move the worktree out of the workweave, and run `rwv doctor --fix`,
which puts the member's own checkout there. To keep commits it holds, fetch them from
where it stands then into `<weave>/<repo_path>`.

#### `weave-clone-is-worktree`

**Report-only.** The weave path itself is a linked worktree of some other
clone — full inversion. There is no canonical store at the manifest slot at
all.

**What to do:** replace `<weave>/<repo_path>` with a full standalone clone (or
move the parent clone's `.git` directory into `<weave>/<repo_path>`) and re-link
any dependent workweave worktrees against it.

### `missing-canonical-clone`

**Warning. Report-only.** A workweave worktree whose canonical clone — the
primary-weave clone it was linked from — is gone from disk. git commands in
the dependent worktree then fail opaquely; this finding names the true root
cause instead of letting the failure be misread as live local edits.

Doctor reports it from the primary weave and from inside the workweave.

**What to do:** run `rwv update --project <project>` at the primary weave to
clone it again, then `rwv doctor --fix` there, which relinks every workweave
checkout of it as [`dangling-link`](#dangling-link) describes, keeping their
files. A branch that lived only in the deleted clone is gone with it, so the
workweave's branch is created again at the pinned revision. There is no
auto-fix for the clone itself because doctor never clones — network access
stays behind explicit verbs.

A verb that needs the canonical clone to give a workweave its worktree
refuses with this token and names
`rwv update --project <project>`, `<project>` being the workweave's own. Run it
at the primary weave: a bare `rwv update` there updates only the active
project's members, so for a workweave of any other project it materializes
nothing. Then re-run the verb, or `--continue` the operation that parked on
it.

### `uninitialized-submodule`

A member checkout in a workweave has a `.gitmodules` file, but one or more of
its listed submodule paths are empty. A member whose manifest entry says
`recurse-submodules = false` is not reported, nor is a submodule git's own
`submodule.<name>.update = none` declines. Detection reads only local data.
Doctor reports it from the primary weave for every workweave, and from inside
a workweave for that one. See [Submodules](./formats.md#submodules) for how
rwv checks submodules out.

#### `fetched`

**Warning. Auto-fixable.** The canonical clone's copy of each listed submodule
holds the commit the member records.

**What to do:** `rwv doctor --fix` checks them out from those copies. No
network is involved.

#### `unfetched`

**Warning. Report-only.** The canonical clone holds no copy of each listed
submodule with the commit the member records.

**What to do:** run the `rwv update --repo <path>` the message names in that
workweave. It fetches the commits into the canonical clone's copies, without
moving a submodule already checked out there, and checks them out in the
workweave. `--fix` itself never reaches the network, so it leaves this
finding as it is.

### `provenance`

#### `remote-url-mismatch`

**Warning. Report-only.** None of the clone's remotes names the same remote
as the manifest's `url`, registry shorthand read as the URL it resolves to. A
`url` that resolves to no remote is not compared. Until it is reconciled, a
push may publish to the wrong remote.

**What to do:** decide which is right and change the other. `--fix` has no arm
here because that decision is yours: a `reference`-role repo may point at a
different remote on purpose — a local mirror, say — and the message says so
when the role is `reference`.

#### `relative-remote`

**Warning. Report-only.** The clone records its remote as a relative path, such
as `../up.git`. git reads a relative path from the top of whichever checkout it
runs in, and every workweave checkout of a member shares the canonical clone's
remote, so the one path names a different remote from each checkout: a push
from a workweave goes somewhere other than a push from the primary weave. The
path is not compared with the manifest's `url`.

**What to do:** give the remote an absolute URL. The message names the command,
with the URL the manifest's `url` resolves to:
`git -C <repo> remote set-url origin <url>`. `rwv member add --adopt` refuses such a
clone with `no-remote-url`.

#### `unresolvable-url`

**Error. Report-only.** The manifest's `url` is neither a URL nor registry
shorthand, such as a plain path, so it names no remote. Every clone of the
member refuses with `unresolvable-repo-source`: `rwv clone` or `rwv update` on
another machine, and `rwv sync` into a weave without it. Doctor reports it whether or not a clone
is on disk; when none is, this is the only finding for the entry, with no
`dangling-reference` beside it.

**What to do:** run the `rwv member set-url <path> <url>` the message prints: it records the entry's `url` as a
URL, whether or not a clone is on disk, and `rwv update` then clones the member. The message names the
`file://` spelling of an absolute path, which is how a local remote is written.
`--fix` has no arm here because rwv cannot tell which remote you meant.

#### `placement-disagreement`

**Warning. Report-only.** The manifest key disagrees with the path the
entry's own URL derives to under the canonical
`{registry}/{owner}/{repo}` layout. `--fix` has no arm here for the same
reason `remote-url-mismatch` has none: converging re-keys an entry and may
move a checkout, and whether the recorded path is the wrong side is the
operator's call. This is a different comparison
from `remote-url-mismatch` — that one compares the manifest URL against the
clone's remotes' URLs; this one compares the manifest *path* against
`placement` of the manifest URL — so an entry can trip either, both, or
neither independently.

The URL it takes is the entry's URL on the project's default branch, the
one the member was added with, so a mirror URL that another branch's entry
carries (`rwv member set-url` on that branch) raises no finding. A member the
default branch does not list is compared by the URL it has where it is read.

`reference`-role and `fork`-role entries are exempt: a `reference` mirror URL
under the path of the upstream it mirrors, or a `fork` keyed on either its
fork coordinates or its upstream coordinates (per [Roles](./roles.md) §`fork`),
is an expected layout and raises no finding.

**What to do:** the message names both paths and the command:
`rwv member place <recorded-path>`, run in the primary weave. It
moves the checkout to the derived path unless a clone of the entry's remote
already stands there, re-keys the entry with its role and settings, carries the
pin in `rwv.lock`, and commits the entry and the pin together. It refuses where
the derived path is another entry's or holds another clone, and while a
workweave holds a worktree of the clone. Moving the checkout by hand alone
leaves this finding and adds a [`dangling-reference`](#dangling-reference) at
the recorded path; `rwv member place` run after it re-keys the entry to where the
clone stands.

A workweave's checkout of the member is a worktree of the canonical clone, so
moving the canonical clone strands it. In the primary weave, when workweaves
hold worktrees of the clone, the message names each one and puts landing and
retiring it first: commit or set aside its edits and run `rwv land --retire`
from it, which lands its commits on the primary weave's branch. The `--json`
record's `converge` carries those workweaves as `{"here": {"retire_first":
[...]}}`. In a workweave, the finding names no move: `converge` is
`"from-primary"`, and the steps run in the primary weave.

---

## Branches

### `alignment`

A member's checkout, or the project repo's, is not where the checked-out project branch says it should be: on a branch other than the expected one, detached where it should be attached, or attached where it should be detached; or the workspace's record of what it last aligned for no longer matches the branch.

**Why.** The checked-out project branch's record, its member entries and its lock say which branch each member sits on, and where a member's branch is checked out in another workspace, or does not reach the commit the lock pins, that it sits detached at the pin. A checkout anywhere else builds something other than what the branch describes, and a lock written from it would record that. `rwv update` moves the members it can without leaving a commit on no ref, and reports the rest with the commits that would be left. A member two projects list has one checkout: activating a project leaves it where it is, so `rwv activate` refuses one that is not aligned for the incoming project and names `--update`, which aligns it first.

**States.** A verb that judges a repo in one of these prints `rwv <verb>: <repo>: alignment <state>`, with what the state lists beneath it, and refuses unless its row below says it completes.

| State | Means | Refused by |
|---|---|---|
| `on branch` | the checkout is on a branch other than the expected one, and no commit it holds would be left on no other branch or restore point if it moved off | `rwv update` reports it for a checkout it did not move, one with uncommitted changes or an operation in progress; `rwv status` reports it; `rwv activate`, for a member shared with the project the weave root presents; `rwv update` and `rwv pull`, for a member of a project the weave root does not present; `rwv update --remote`, for a member whose expected branch is checked out nowhere, since the pin it records would leave the checkout behind; `rwv sync`, for a member it would move; `rwv land`, for a member here, or in the target's workspace; `rwv cherry-pick`, for a member the port copies onto, or one `--except` names; `rwv switch`, for a member it would move; `rwv lock`, for a member it would pin; `rwv push`, for a member it would publish |
| `on branch with stray commits` | the checkout is on a branch other than the expected one, which is neither a declared branch nor named after a recorded weave branch, and holds the commits listed that no other branch, remote-tracking branch or restore point reaches | `rwv update` reports it and leaves the checkout; `rwv status` reports it; `rwv activate`, `rwv update`, `rwv update --remote` and `rwv pull`, as `on branch` is refused; `rwv sync`, for a member it would move; `rwv land`, for a member here, or in the target's workspace; `rwv cherry-pick`, for a member the port copies onto, or one `--except` names; `rwv switch`, for a member it would move; `rwv lock`, for a member it would pin; `rwv push`, for a member it would publish |
| `detached` | the checkout is detached where it is not expected to be, and no commit reaches it that a branch lacks | `rwv update` reports it for a checkout it did not move; `rwv status` reports it; `rwv activate`, `rwv update` and `rwv pull`, as `on branch` is refused; `rwv sync`, for a member it would move; `rwv land`, for a member here, or in the target's workspace; `rwv cherry-pick`, for a member the port copies onto, or one `--except` names; `rwv switch`, for a member it would move; `rwv lock`, for a member it would pin; `rwv push`, for a member it would publish |
| `detached with unpushed commits` | the checkout is detached and holds the commits listed, which no branch or remote-tracking branch reaches | `rwv update` reports it and leaves the checkout; `rwv status` reports it; `rwv activate`, `rwv update` and `rwv pull`, as `on branch` is refused; `rwv sync`, for a member it would move; `rwv land`, for a member here, or in the target's workspace; `rwv cherry-pick`, for a member the port copies onto, or one `--except` names; `rwv switch`, for a member it would move; `rwv lock`, for a member it would pin; `rwv push`, for a member it would publish |
| `unaligned` | the lock has no entry for the member and its expected branch is found nowhere, so it stays where it is and its pin stays out of the lock | `rwv land`, for a member of the target's workspace not on the branch the landing lands into; `rwv update` and `rwv status` report it |
| `project moved` | the project repo is on another branch than the one the workspace last aligned its members for, which still exists, named in the subject | nothing refuses at the project level; `rwv status` reports it as a fact, and each member not aligned for the checked-out branch reports its own line |
| `project unaligned` | the workspace has no record of the branch it last aligned its members for, or that branch is gone | `rwv status` reports it; `rwv update` records it |
| `project detached` | the project repo's checkout is on no branch and the workspace was not made detached; the commits it holds that no branch reaches are listed | `rwv update`; `rwv branch create`, with no spelling, since it needs a checked-out branch; `rwv branch rename`, `rwv workweave create`, `rwv sync` and `rwv land`, since it needs a checked-out branch; `rwv status` reports it |

**Choices.** Each state's choices print under `choices:` in this order, with a directory named where a choice does not run where the verb did. A state with no row here prints none.

| State | Choice | Spelled | Where | Keeps work because |
|---|---|---|---|---|
| `on branch` | C6: align members for the checked-out branch | `rwv update` | here | moves only what alignment moves |
| `on branch`, for `rwv activate` | C6: align members for the checked-out branch | `rwv activate <project> --update` | here | moves only what alignment moves |
| `on branch with stray commits` | C15: copy these commits onto `<b>` | VCS action (git: `git -C <b-checkout> cherry-pick -x <ids>`); then `rwv lock --commit` | where `<b>` is checked out | a copy adds only |
| `on branch with stray commits` | C14: keep this work on a branch, then return to the expected branch | VCS action (git: `git -C <checkout> branch <name> <sha>`); then `rwv update` | any workspace | the branch holds the work before anything moves |
| `detached` | C6: align members for the checked-out branch | `rwv update` | here | moves only what alignment moves |
| `detached`, for `rwv activate` | C6: align members for the checked-out branch | `rwv activate <project> --update` | here | moves only what alignment moves |
| `detached with unpushed commits` | C14: keep this work on a branch, then return to the expected branch | VCS action (git: `git -C <checkout> branch <name> <sha>`); then `rwv update` | any workspace | the branch holds the work before anything moves |
| `detached with unpushed commits` | C15: copy these commits onto `<b>` | VCS action (git: `git -C <b-checkout> cherry-pick -x <ids>`); then `rwv lock --commit` | where `<b>` is checked out | a copy adds only |
| `unaligned` | C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| `unaligned` | C18: start `<m>`'s `<b>` at a commit you choose | VCS action (git: `git -C <checkout> branch <name> <sha>`); then `rwv update` | any workspace | creates only |
| `project moved` | C30: return the project repo to a branch, or start one carrying the edits | `rwv switch <b>` | here | moves only what alignment moves |
| `project moved` | C6: align members for the checked-out branch | `rwv update` | here | moves only what alignment moves |
| `project unaligned` | C6: align members for the checked-out branch | `rwv update` | here | moves only what alignment moves |
| `project detached` | C14: keep this work on a branch, then return to the expected branch | VCS action (git: `git -C <checkout> branch <name> <sha>`); then `rwv switch <b>` | here | the branch holds the work before anything moves |
| `project detached` | C30: return the project repo to a branch, or start one carrying the edits | `rwv switch <b>` | here | moves only what alignment moves |
| `project detached` | C30: return the project repo to a branch, or start one carrying the edits | `rwv branch create <W> --target <T>`; `rwv branch create <W> --declared` | here | moves only what alignment moves |

**Where this sits.** [Alignment](../explanation/joints/alignment.md); [Clone topology](../explanation/joints/clone-topology.md); [Workweave lifecycle](../explanation/joints/workweave-lifecycle.md); [Shared refs and drift](../explanation/joints/shared-refs-drift.md).

#### `on-branch`

**Warning. Report-only.** The checkout is on a branch the workspace does not expect, and moving it to the expected state leaves every commit it holds on some other ref. **What to do:** `rwv update`, which moves it.

#### `on-branch-with-stray-commits`

**Warning. Report-only.** The checkout is on a branch the workspace does not expect, and it holds commits that no other branch, remote-tracking branch or restore point reaches, listed. `rwv update` leaves it. **What to do:** copy the commits onto the expected branch, or keep them on a branch of their own and run `rwv update`; the message names the command.

#### `detached`

**Warning. Report-only.** The checkout is detached where the workspace expects it on a branch, or at another commit than its pin, and no commit reaches it that a branch lacks. **What to do:** `rwv update`, which returns it.

**Means.** the checkout is detached where it is not expected to be, and no commit reaches it that a branch lacks

**Refused by.** `rwv update` reports it for a checkout it did not move; `rwv status` reports it; `rwv activate`, `rwv update` and `rwv pull`, as `on branch` is refused; `rwv sync`, for a member it would move; `rwv land`, for a member here, or in the target's workspace; `rwv cherry-pick`, for a member the port copies onto, or one `--except` names; `rwv switch`, for a member it would move; `rwv lock`, for a member it would pin; `rwv push`, for a member it would publish

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C6: align members for the checked-out branch | `rwv update` | here | moves only what alignment moves |
| C6: align members for the checked-out branch (for `rwv activate`) | `rwv activate <project> --update` | here | moves only what alignment moves |

#### `detached-with-unpushed-commits`

**Warning. Report-only.** The checkout is detached and holds commits no branch or remote-tracking branch reaches, listed. `rwv update` leaves it. **What to do:** keep the commits on a branch, then run `rwv update`; the message names the command.

#### `unaligned`

**Warning. Report-only.** The lock has no entry for the member and its expected branch exists nowhere, so it stays where it is. **What to do:** pin it at a commit you choose, or start its branch at one.

**Means.** the lock has no entry for the member and its expected branch is found nowhere, so it stays where it is and its pin stays out of the lock

**Refused by.** `rwv land`, for a member of the target's workspace not on the branch the landing lands into; `rwv update` and `rwv status` report it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| C25: pin it at a commit you choose on its declared branch | `rwv member pin <m> <rev> --commit` | a workspace with the branch checked out | re-pins by name; restore point for a checkout on no branch |
| C18: start `<m>`'s `<b>` at a commit you choose | VCS action (git: `git -C <checkout> branch <name> <sha>`); then `rwv update` | any workspace | creates only |

#### `project-detached`

**Warning. Report-only.** The project repo's checkout is on no branch, and the workspace was not made detached, so no record says how its members should sit. The commits it holds that no branch reaches are listed. **What to do:** keep them on a branch if there are any, then switch the project repo back to a branch.

## Working state and in-flight operations

### `record-drift`

What the VCS records for a repo's paths does not match its HEAD tree. Where the
branch the checkout is on was moved forward without its files (for git, by
`git update-ref`, run in another worktree of the same store or in the checkout
itself), the record still holds the old tip's content (for git, the index
entries). Read path by path, as
[Shared-refs drift](../explanation/joints/shared-refs-drift.md) describes; one
checkout can carry both sub-kinds. In `--json`, the finding carries `moved`:
the commit the files stand at (`from`), the branch's tip (`to`) and how many
commits the tip is ahead (`ahead`), or `null` where the branch did not move
under the checkout.

#### `safe-to-fix`

**Warning. Auto-fixable.** The checkout's branch moved forward under it, and
at least one path the move changed still has the old tip's content recorded, with
a file holding the old tip's content or already HEAD's.

**What to do:** `rwv doctor --fix` gives those paths HEAD's records and
files, and reports each one. It reads the checkout again just before writing,
and the VCS refuses where a path changed after it was read; then nothing is
written, the paths are named as drift left in place with the reason, and the
fix reports an error. Running `rwv doctor --fix` again reads them afresh;
where the reason is unresolved conflicts in the checkout, resolve those first.

#### `live-recorded`

**Warning. Report-only.** At least one path's record differs from HEAD for a
reason the branch's move does not account for: a change of yours recorded for the
next commit (for git, staged), a deletion or revert included, or a path both the move and you changed.
It can also be drift rwv cannot show: an old commit's content in a checkout
whose history records no move under it, or one that already took part of the
move. `--fix` does not touch it.

**What to do:** when the checkout also has `safe-to-fix` drift, run
`rwv doctor --fix` first: committing or setting aside drift records or sets aside
the move's reverse with your change. Then commit it if it is your change, or
set it aside (for git, `git -C <checkout> stash push`) if it is not: nothing is committed
and nothing is lost. Then re-run.

Where a path both the move and you changed is among them, `--fix` writes
nothing to the checkout and refuses it as `edits` `moved and edited`:
`rwv doctor --fix --merge-edited-drift <checkout>` keeps the working copy and the VCS's record
of it as a restore point and has the VCS merge your edit onto the moved tip, and
`rwv doctor --fix --set-aside-edited-drift <checkout>` has the VCS set your edit aside against
the tip your files held, gives the file the moved tip's content, and prints
the VCS action that merges it back (for git, `git stash apply`).

### `working-tree-drift`

A repo's working-tree files do not match its HEAD tree. Read path by path, as
for `record-drift`. The finding carries `moved` as `record-drift` does.

#### `safe-to-fix`

**Warning. Auto-fixable.** The checkout's branch moved forward under it, and
at least one file the move changed, with its record, still holds the old
tip's content, which a commit reachable from HEAD keeps.

**What to do:** `rwv doctor --fix` gives those files HEAD's content, and
reports each one. What it replaces is the old tip's content, which that tip
holds. A return to the old tip recorded for the next commit, made after a refresh by hand, cannot be
told from this drift, and is refreshed the same way; commit such a return
first to keep it.

#### `live-edits`

**Warning. Report-only.** At least one file differs from HEAD for a reason the
branch's move does not account for: your edit, whatever commit already holds
its content (a deletion, a file returned to an earlier version, a copy, a mode
change), or a file both the move and you changed. It can also be drift rwv
cannot show, as for `live-recorded`. `--fix` does not touch it.

**What to do:** when the checkout also has `safe-to-fix` drift, run
`rwv doctor --fix` first: committing or setting aside drift records or sets aside
the move's reverse with your edits. Then commit them if they are your changes,
or set them aside (for git, `git -C <checkout> stash push`) if they are not: nothing is
committed and nothing is lost. Then re-run.

Where a file both the move and you changed is among them, `--fix` writes
nothing to the checkout and refuses it as `edits` `moved and edited`:
`rwv doctor --fix --merge-edited-drift <checkout>` keeps the working copy and the VCS's record
of it as a restore point and has the VCS merge your edit onto the moved tip, and
`rwv doctor --fix --set-aside-edited-drift <checkout>` has the VCS set your edit aside against
the tip your files held, gives the file the moved tip's content, and prints
the VCS action that merges it back (for git, `git stash apply`).

### `orphaned-starting-state`

The starting states filed under a `refs/rwv/pre-op/<op-id>` key whose op id matches
no `.rwv-op` file of any workspace of the weave: a checkout's, and one per
branch the operation moved without a checkout. The workspaces are the primary
and every workweave a project's index records, wherever its directory is, so a
`rwv doctor` run anywhere in the weave judges a key the same way. While a
workspace that may hold a record cannot be read, because an index does not
read, a recorded directory is not there, or a record names no operation this
rwv reads, no key is judged: the run reports which, at warning severity, and
`--fix` drops nothing. The finding judges every tip filed under the key.

#### `redundant`

**Warning. Auto-fixable.** A branch reaches every tip filed under the key.

**What to do:** `rwv doctor --fix` drops the key's starting states, first keeping as
a restore point any tip that no branch reaches by the time it runs. No commit is lost.

#### `live`

**Warning. Auto-fixable.** Some tip filed under the key is reached by no
branch: a starting state is the last pointer to it, the same reason the reflog is
never cut. A starting state an earlier release kept after its operation ended (a
tombstone) is one.

**What to do:** `rwv doctor --fix` keeps each such tip as a restore point, then drops
the key's starting states: `rwv restore-point list` shows what it holds and `rwv restore-point drop` drops it
when it is not wanted. Nothing reads a starting state as a restore point before `--fix`
converts it, and no commit is lost in the conversion.

A starting state that belongs to an operation still in flight is never reported as
orphaned: that covers both of a `land`'s starting states, the one in the
workspace it replays in and the one in the workspace it advances, for as long
as the operation's record exists.

### `orphaned-record`

**Warning. Auto-fixable.** An operation's step records stand in a member's
store, and no `.rwv-op` file of any workspace of the weave names the
operation: it stopped, and its record was then discarded, so neither
`--continue` nor `rwv abort` will release them. The workspaces read are the
ones `orphaned-starting-state` reads, and while one of them cannot be read no
record is judged. A step record keeps each commit the step wrote reachable.

**What to do:** `rwv doctor --fix` keeps as a restore point each commit the records
hold that no branch reaches, then releases them: `rwv restore-point list` shows what
it kept. No commit is lost.

### `ended-outside-record`

**Warning. Auto-fixable.** A checkout's record of a stopped operation, such as a
carry set back by a walk-away, stands in the checkout's private state, and the
checkout no longer stands where the stop left it: the operator moved HEAD with
git while the stop waited. No verb continues a stop that does not stand, so the
record would stay. The finding is reported by the doctor of the workspace the
checkout belongs to, and carries the checkout's path.

**What to do:** `rwv doctor --fix` in that workspace releases the record. The
files are as git left them, and the restore points the operation kept stay
listed in `rwv restore-point list`: nothing is lost.

### `unrecognized-starting-state-ref`

**Warning. Report-only by default.** A ref below `refs/rwv/` in no namespace
rwv writes (`pre-op`, `backup`, `records`), or one under `refs/rwv/pre-op/` that
no op id names. This rwv did not file it: it is
a hand-made ref, a damaged name, or one a newer rwv filed, which this one
cannot tell apart. The finding carries the `ref_name` and the holding repo's
`absolute_path`. Refs live in the store a clone shares with its workweave
checkouts, so one ref is one finding, however many checkouts see it.

**What to do:** if a newer rwv may have filed it, run the newer rwv. Plain
`rwv doctor --fix` leaves the ref. `rwv doctor --fix --drop-unrecognized-refs`
keeps the commit the ref points at as a restore point where no branch reaches
it (`rwv restore-point list` shows it, `rwv restore-point drop` discards it),
then removes the ref, and with it whatever a newer rwv recorded in it. A ref
that points at no commit is left and reported.

### `unanchored-restore-point`

**Warning. Auto-fixable.** A checkout's stopped or interrupted write names a
restore point (a carry's, a set-aside's, or a restore's) whose name the store no
longer holds, though the commit it held is still there: its ref under
`refs/rwv/backup/` was deleted outside rwv. Nothing keeps that commit from
being pruned while the restore point has no name. The finding carries the
`restore_points` and the checkout's `absolute_path`; `rwv status` reports the
checkout as `unanchored`.

**What to do:** `rwv doctor --fix` names each restore point again at the commit the
write recorded. Finishing the write, walking away from it with `rwv restore-point
restore <repo> <restore-point> --whole`, and continuing its stop each name it again
before anything else.

### `op-stopped`

**Warning. Report-only.** An operation is stopped at a workspace: its
`.rwv-op` record stands there. The finding names the verb that started it
(`sync`, `land`, `pull`, `update-remote`, `cherry-pick` or `adopt`), when it started,
the workspace, and the continue and abort that end it. Where the operation is
stopped at the check of a text merge of `rwv.toml`, it says so, with the two
`--keep` spellings that settle it. A file whose op id, verb, project, workspaces and
start time parse is reported, and its starting states held live, even when the
rest of it does not parse, since `rwv abort` can still restore from them. A
file whose op id does not parse, or that another release's record schema
wrote, is [`unreadable-op-record`](#unreadable-op-record) instead.

`--fix` leaves it: another terminal may be
mid-conflict-resolution, and rwv has no daemon that could know which workspace
the op record legitimately belongs to.

**What to do:** inspect it, then either resume with the `--continue` the
finding names — an op is only resumable under the verb that started it — or
`rwv abort` to roll back.

### `unreadable-op-record`

**Warning. Report-only.** A `.rwv-op` file this rwv does not read whole: a
field missing, one it does not know, a value of another type or variant, or a
record schema this one does not read. Nothing can resume the operation or restore from its
starting states, and every verb that reads the record, run in its workspace or in a
workspace the operation leases, refuses with this kind and the same message.
`rwv status` reports it instead of refusing.

Without the record, which starting states are the operation's cannot be told, so
while one stands no starting state whose operation it may name is reported as
`orphaned-starting-state`, and `--fix` drops none of them.

**What to do:** if another release wrote it, that release resumes or aborts
the operation. Otherwise `rwv abort --discard-unreadable-record`, run in the
workspace the message names or in one the operation leases, ends it: it
removes the record, the leases it holds on other workspaces and its landing
claims, and moves nothing back, since only the record says which tips are the
operation's own. It lists each repo it leaves stopped in a VCS operation and
each starting state it leaves; once no record claims a starting state, `rwv doctor`
reports it as `orphaned-starting-state`, and `rwv doctor --fix` keeps each tip it
holds that no branch reaches as a restore point before dropping it.

### `entry-unreadable`

**Warning. Report-only.** A file in `.rwv-entries`, the record of a command that
writes and was cut short, that this rwv does not read whole: a field it does
not know, a kind of change another release wrote, bytes that are not
a record, or a file that can't be opened. While it stands, every command that writes in the stores it names
refuses, since nobody can tell what the run held; where not even its head can be read, every
command that writes in the weave does. Commands that only read name it.

`--json` carries `file`, the entry's `id` (its file's name without `.json`)
and `error`.

**What to do:** the finding names, first, the release that can end the run
properly where there is one (upgrade, where the record is of a later
version). Then it prints the line that gives that up,
`rwv -C <weave> doctor --end-where-it-stands <id>`, which ends it with everything where it
stands; where nobody can tell what the run was, that is the only line. A file that
can't be opened is named with the system's error: once it opens again, the next
command that writes here ends the run by itself. Nothing is written or removed but the entry; the output says what it
could and could not tell of the run, and where its text is kept. See
[Release a hold nothing can end](../how-to/release-a-hold-nothing-can-end.md).

### `dead-op-lease`

**Warning. Auto-fixable.** A `.rwv-op-held` whose recorded owner workspace
is there and has no matching `.rwv-op`. A lease whose owner is not there is
[`unreadable-holder`](#unreadable-holder) instead. Unlike `op-stopped`, this one *is* auto-fixable,
because the classification is structural rather than temporal: the lease
pointer resolves to no paired owner record. No wall clock, no timeout, no
liveness guess. Dropping a lease whose owner is provably absent cannot clobber
an in-flight operation, because there is no such operation.

The lease's age is reported as context — never as a decision input. The two
sub-kinds share that disposition and differ only in what they name:
`owner-record-absent` (the owner workspace has no `.rwv-op` at all — the
classical crash between acquire and mark) and `owner-op-id-mismatch` (the
owner has an `.rwv-op`, but for a different operation, so this lease points at
one that has already finished).

Verbs that read the op record (`rwv sync`, `rwv land`, `rwv abort`, `rwv
status`) refuse with this kind when they meet such a lease, naming the
workspace that holds it: with no owner record, nothing can resume or abort the
operation the lease names.

**What to do:** `rwv doctor --fix`, run in the workspace holding the lease,
removes it.

### `claim-owner-unreachable`

**Warning. Auto-fixable.** A target's landing claim names an operation whose
owner path is a directory that is not a workspace. Only a workspace that is
here and records no such operation proves the operation gone, so no landing
takes this claim over: a landing into the target waits on it and then refuses
with this kind, naming the operation and its workspace. A claim whose owner
path is not there at all (a deleted workweave, one on another mount, one
outside a sandbox the verb runs in) is [`unreadable-holder`](#unreadable-holder)
instead, and `--fix` keeps it.

**What to do:** if the operation still runs where its workspace is, end it
there with its `--continue` or `rwv abort`. If it is gone, `rwv doctor --fix`
releases the claim, and the next landing into the target runs.

### `claim-unreadable`

**Warning. Report-only by default.** A target's landing claim, or a takeover
guard beside one, holds what this rwv does not read: it names no `format`
marker, names another release's format, or names this rwv's and holds
something else, so it is corrupt or another release wrote it. The finding names the file and shows what it holds. Whether the operation it stands for
still runs cannot be told, so no landing takes it over: a landing into the
target waits on it and then refuses with this kind. Bare `--fix` reports it
and changes nothing.

**What to do:** if a landing of another rwv release holds it, end that landing
with the release that started it, by its `--continue` or `rwv abort`. If none
does, the refusal a landing prints names the one command that releases the
claim on its target and no other:
`rwv doctor --fix --project <project> --release-unreadable-claims-on <target>`.
`rwv doctor --fix --release-unreadable-claims <path>` releases the claim or
guard at that path, once for each, the path the finding prints; it has no form
that releases every one, and a path that is none of the run's findings
refuses. Either gives up the
claim a live landing of another release would hold, which is the consent the
flag stands for, and the next landing into the target runs. A file that holds
something else by the time the release reaches it, readable again or not, is
left for the next report. Both flags are refused without `--fix`.

### `claim-holder-unreachable`

**Warning. Report-only by default.** A fetch claim (`.rwv-fetch.lock` in an
object store), a workweave-index claim, or an owned-digest claim file on a
filesystem with no file locks records a holder on another host, or one this
host cannot name. Where the filesystem has file locks the lock shows whether the
holder runs, and this finding never arises. Here nothing on this host can show
whether the holder ended, so no run takes the claim over: a fetch, a pull or a
workweave edit that needs it waits and then refuses with `state-claim-held`.
The finding names the file and the pid and host the claim records. Bare `--fix`
reports it and changes nothing.

**What to do:** run the verb again from the host the claim names; a holder that
has ended there releases it. If that host is gone,
`rwv doctor --fix --release-unreachable-claims <path>` releases the claim file at
that path, the one the finding names. It gives up the claim a holder that still
runs would have, which is the consent the flag stands for, so it names one
claim and has no form that releases every one; a path that is none of the run's
findings refuses. A claim that records something else by the
time the release reaches it is left for the next report. The flag is refused
without `--fix`.

### `claim-unopenable`

**Warning. Report-only.** A target's landing claim, or a takeover guard beside
one, cannot be read at all: a file this user may not read, or something at its
path that is not a file. The finding names the path and the error. Whose claim
it is cannot be told, and its contents cannot be compared before a removal, so
nothing in rwv releases it: a landing into the target waits on it and then
refuses with this kind.

**What to do:** if it is a file this user may not read, a landing run as
another user holds it: end that landing as that user, or make the file
readable to this one, and `rwv doctor` then reports what it holds. If what
stands there is not a file, rwv did not put it there: remove it.

### `checkout-busy`

A checkout another process is writing. rwv holds a checkout for the length of
each write it makes there, and a reader takes no part in that: `rwv status`
and `rwv doctor` read whether it is held without holding it, so two readers
never make each other read busy. Nothing writes a busy checkout: `--fix`, a
landing into its workspace and every other verb leave it to the process that
holds it. The finding names the checkout and, where rwv's own write holds it,
what that write is and the process.

#### `rwv`

**Warning. Report-only.** A live rwv call holds it.

**What to do:** wait for it to end, then run the same command.

#### `other-host`

**Warning. Report-only by default.** On a filesystem with no file locks, an
rwv call on a host this one cannot check holds it: nothing on this host can
show whether that call has ended. The finding names the process and the host.

**What to do:** run the command again from that host. If that host is gone,
`rwv doctor --fix --release-unreachable-claims <checkout>` names this run the holder in
its place, so the write reads as `checkout-interrupted` once the run ends.
It gives up the hold a call that still runs there would have, which is the
consent the flag stands for.

#### `left-running`

**Warning. Report-only.** An rwv call was cut short, and the VCS process it
started still runs there. The finding names that process. Once it exits the
checkout reads `checkout-interrupted`.

**What to do:** wait for it to exit, then run the same command.

#### `vcs-mark`

**Warning. Report-only.** The VCS's own in-use mark stands there (git's
`index.lock`).

**What to do:** if no VCS command runs there, remove the mark, then run the
same command.

#### `cut-short`

**Warning. Report-only.** An rwv call was cut short as it wrote there, and the
in-use mark it laid still stands (git's `index.lock`, which then begins with
`rwv`). It keeps the VCS out of files that stand half written.

**What to do:** leave the mark where it is. The next rwv command that writes
there ends what was cut short, and takes the mark away.

### `checkout-unrecorded-clean`

**Warning. Auto-fixable.** A checkout whose record of its moves was cleared
(a garbage collection expired it, or the VCS records none) and that holds no
tracked edit, so its files are its tip's. Until the record is written again,
a move of its branch made from another checkout cannot be told from one made
here.

**What to do:** `rwv doctor --fix` records it as standing at its tip, as does
the next verb that leases its workspace (a landing into it, `rwv sync`,
`rwv pull`, `rwv cherry-pick`, `rwv update --remote`), which says so in one
line. A record that cannot be written is named, and the verb goes on.

### `checkout-interrupted`

**Error.** A write rwv began in a checkout was cut short, by a kill or by a
step the VCS refused, and no process is left to finish it. A create or a
remove of a linked checkout cut short is reported as
[`interrupted-checkout-write`](#interrupted-checkout-write) instead. The finding names
the checkout, the kind of write, the VCS's own words where a step failed, and
the verb that finishes it. While it stands, a verb that would write the
checkout and does not finish such writes refuses naming that verb.

#### `keyless`

**Error. Report-only by default.** A write no operation owns, or a step of an
operation whose record no workspace of the weave holds any more. `rwv doctor --fix
--abandon-interrupted` ends either one. The verb that makes writes of its kind
finishes one that no operation made:

| Write | Finished by |
|---|---|
| bringing a checkout up to its branch's tip | any verb that brings up checkouts, or `rwv doctor --fix` |
| moving, switching or detaching a checkout | `rwv switch`, or aligning outside an operation (`rwv update`) |
| a commit | `rwv lock --commit` |
| carrying edits over a move | `rwv doctor --fix --merge-edited-drift <checkout>` |
| setting edits aside | `rwv doctor --fix --set-aside-edited-drift <checkout>` |
| restoring a restore point, begun by rwv 0.28 or earlier | nothing: `rwv doctor --fix --abandon-interrupted` ends it, and the restore is typed again |

**What to do:** run the line the finding names. Where the verb cannot finish the
write, because the checkout has moved on since, or no verb does, `rwv doctor --fix
--abandon-interrupted` ends it: the checkout is left as it stands, and
what it held is kept as a restore point the run names.

#### `in-an-operation`

**Error. Report-only.** A step of an operation. Only that operation finishes
it. The finding names the operation and the workspace that holds its record.
Where that record, or a workspace that may hold it, cannot be read, the finding
names the line that settles that first.

**What to do:** run that operation's `--continue`, or `rwv abort`, in that
workspace, or the line the finding names.

---

## Cargo observatory

Both findings are warnings and both are report-only. rwv observes across
sovereign repos; it does not mandate to them.

### `interrupted-checkout-write`

A create or remove of a checkout linked to a store stopped part way, killed or failed in a VCS step, and its marker stands in the store's shared state with no live holder.

**Why.** A create cut short leaves a checkout registered with only some of its files written; a remove cut short leaves one partly deleted. Each is finished by what its marker records, and only by that: a file written there since is kept, never written over, and a checkout whose HEAD has moved since is not finished at all, since a commit made there is not the write's to finish over. `rwv status` and `rwv doctor` report it, and `rwv doctor --fix` finishes it, saying what it kept.

**States.** A verb that judges a repo in one of these prints `rwv <verb>: <repo>: interrupted-checkout-write <state>`, with what the state lists beneath it, and refuses unless its row below says it completes.

| State | Means | Refused by |
|---|---|---|
| `create` | a create of this checkout stopped after registering it and before writing every file | every verb that makes, removes or writes a checkout at that path: `rwv workweave delete` and `rwv land --retire`, for a checkout of the workweave; an operation's own `--continue` finishes one a step of that operation began instead; `rwv abort` does too; `rwv status` and `rwv doctor` report it |
| `remove` | a remove of this checkout stopped after keeping its work and before deleting all of it | every verb that makes or writes a checkout at that path: `rwv land --retire`, for a checkout of the workweave; `rwv workweave delete` and `rwv member remove --delete` finish it instead; an operation's own `--continue` finishes one a step of that operation began instead; `rwv abort` does too; `rwv status` and `rwv doctor` report it |

**Choices.** Each state's choices print under `choices:` in this order, with a directory named where a choice does not run where the verb did. A state with no row here prints none.

| State | Choice | Spelled | Where | Keeps work because |
|---|---|---|---|---|
| `create` | finish the interrupted create or remove as its marker records | `rwv doctor --fix` | here | writes no file over one that stands and keeps first as a restore point what was written there since; a checkout whose HEAD moved is left |
| `remove` | finish the interrupted create or remove as its marker records | `rwv doctor --fix` | here | writes no file over one that stands and keeps first as a restore point what was written there since; a checkout whose HEAD moved is left |

**Where this sits.** [Destructive operations](../explanation/destructive-operations.md); [Workweave lifecycle](../explanation/joints/workweave-lifecycle.md).

#### `create`

**Error. Auto-fixable.** A create of a checkout stopped part way: rwv was killed, or the VCS failed, after the checkout was registered and before every file was written. Its marker stands in the store's shared state, and the path reads as no checkout any verb can use.

**What to do:** `rwv doctor --fix`. It writes each file the create had not yet written and leaves every file that stands there as it is; anything there that differs from the commit the create was making is kept first as a restore point it names. A checkout whose HEAD has moved since the create started is left as it stands and reported again: the commit made there is not the create's to finish over.

**Means.** a create of this checkout stopped after registering it and before writing every file

**Refused by.** every verb that makes, removes or writes a checkout at that path: `rwv workweave delete` and `rwv land --retire`, for a checkout of the workweave; an operation's own `--continue` finishes one a step of that operation began instead; `rwv abort` does too; `rwv status` and `rwv doctor` report it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| finish the interrupted create or remove as its marker records | `rwv doctor --fix` | here | writes no file over one that stands and keeps first as a restore point what was written there since; a checkout whose HEAD moved is left |

#### `remove`

**Error. Auto-fixable.** A remove of a checkout stopped part way: rwv was killed, or the VCS failed, after it kept the checkout's work and began deleting it. Its marker stands in the store's shared state.

**What to do:** `rwv doctor --fix`. It finishes the removal, first keeping as a restore point it names anything written there since the remove kept its own. A checkout whose HEAD has moved since the remove started is left as it stands and reported again: a commit made there after the remove began is not the remove's to delete.

**Means.** a remove of this checkout stopped after keeping its work and before deleting all of it

**Refused by.** every verb that makes or writes a checkout at that path: `rwv land --retire`, for a checkout of the workweave; `rwv workweave delete` and `rwv member remove --delete` finish it instead; an operation's own `--continue` finishes one a step of that operation began instead; `rwv abort` does too; `rwv status` and `rwv doctor` report it

**Choices.**

| Choice | Spelled | Where | Keeps work because |
|---|---|---|---|
| finish the interrupted create or remove as its marker records | `rwv doctor --fix` | here | writes no file over one that stands and keeps first as a restore point what was written there since; a checkout whose HEAD moved is left |

#### `create-in-an-operation`

**Error. Report-only.** A create or remove of a checkout that a step of an operation began stopped part way: rwv was killed, or the VCS failed, in the middle of it. Its marker names the operation, and the finding names it and the workspace that holds its record.

**What to do:** that operation's own `--continue` or `rwv abort`, run in the workspace the finding names. Each first finishes the write by the per-path rule, keeping first as a restore point it names whatever was written there since; an abort then makes again any checkout the operation removed. `rwv doctor --fix` leaves it, from any workspace. Where no workspace holds that record any more, it reads as the create or remove of no operation.

#### `remove-in-an-operation`

**Error. Report-only.** A create or remove of a checkout that a step of an operation began stopped part way: rwv was killed, or the VCS failed, in the middle of it. Its marker names the operation, and the finding names it and the workspace that holds its record.

**What to do:** that operation's own `--continue` or `rwv abort`, run in the workspace the finding names. Each first finishes the write by the per-path rule, keeping first as a restore point it names whatever was written there since; an abort then makes again any checkout the operation removed. `rwv doctor --fix` leaves it, from any workspace. Where no workspace holds that record any more, it reads as the create or remove of no operation.

### `cargo-version-skew`

**Warning. Report-only.** The same crate is required at different version
strings by two or more cargo workspace members, after `workspace = true`
indirection is resolved.

**What to do:** reconcile the requirements if you want them reconciled. rwv
reports the skew and stops there.

### `cargo-patch-shadowing`

**Warning. Report-only.** A member's `.cargo/config.toml` declares a
`[patch.<registry>].<crate>` key that silently defeats a weave-level entry for
the same key — cargo resolves patches closest-config-wins, per key.

This doubles as the mandatory precheck for derived-patch generation: when a
patch silently does not apply, cargo's own mismatch diagnostic actively
misleads by blaming the registry, so surfacing the shadow at scan time is what
preserves your ability to diagnose the real cause.

**What to do:** remove the member-level key, or accept that the weave-level
one is inert.

---

## The integration channel

Everything above is a finding one of rwv's own scans made, and lands on
`--json`'s `violations` array. A finding an *integration* raised lands on the
`issues` array instead, under its own tag set. The two arrays are disjoint: an
`issues` entry never carries `kind: "core-finding"`.

An `issues` entry carries `integration` (which integration raised it),
`severity`, the operator-facing `message`, and `safe_to_fix` — whether `--fix`
acts on that finding. It is `false` on every finding of a kind the Summary
index marks `Never`, and on a file region you hold the pen on, which `--fix`
reports and never overwrites.

That field is why the entries below open with prose instead of one of the three
marks. On this channel what `--fix` may touch is decided per finding and
travels with it, where a mark is a statement about a whole kind — and one kind
here covers both dispositions at once. `surfacing` reports a link a fresh pass
repairs outright and a link standing over content you wrote; no single mark is
true of both. So read `safe_to_fix` on the finding you have, and take the
entry's **What to do** as the account of when each answer comes up.

### `tool-missing`

The ecosystem CLI the integration drives is not on `PATH`. The integration
names which tool in its message, and reports nothing further about the files
that tool owns, because it has nothing to ask.

**What to do:** install the named tool, or turn the integration off for this
project with `rwv integration set-enabled <name> false` if this weave does not use
that ecosystem. Turning one off leaves
whatever it already authored on disk; see `disabled-integration-artifact`.

### `managed-file-missing`

A file the integration owns is not in the project directory. rwv authors that
file, so its absence is a state a fresh generation reaches rather than a
decision you made.

**What to do:** `rwv doctor --fix`, which re-runs the generation that writes
it. The authoring verbs (`rwv member add`, `rwv member remove`,
`rwv update --remote`, `rwv member set-role`) run the same generation;
`rwv activate`, `rwv materialize` and `rwv workweave create` author nothing and
report the file missing.

### `managed-file-drift`

Owned content on disk differs from what `rwv doctor --fix` or an authoring verb
would write, or the owning tool can no longer read it.

A lock file the ecosystem's tool rewrote is no drift: the tool goes on from it.

A change you made inside `rwv`'s part of a file and did not commit, such as a
path of your own in the marked `members` of `Cargo.toml`, is not repaired
(`safe_to_fix: false`). The message names the line, and every member
that is missing from the file because of it.

**What to do:** `rwv doctor --fix`. It commits what it
rewrote in the project repo, one commit naming the findings it repaired; a
rewritten file that also held edits of yours keeps the rewrite uncommitted,
and the fix names it for your commit. For a change of yours inside `rwv`'s part,
move it out of that part, then run `rwv doctor --fix`.

### `managed-file-user-held`

The owned key or region is present without rwv's ownership marker. You hold
the pen on it.

Always `safe_to_fix: false`: taking over an unmarked region means overwriting
content rwv never wrote and has no record of. `--fix` reports it and moves on.

**What to do:** nothing, if the content is what you want — rwv keeps reporting
rather than acting. The exception is a finding whose message says the next
authoring verb writes the keys: none of them is on disk for that verb to defer
to, so it writes them. To hand the region over, do what the message says: cut
it over by hand, or write the ownership marker it names. What stood in a region
marked by hand is kept as a restore point before `rwv` writes it. The spelling differs
by file format, which is why the finding names it rather than this page.

### `surfacing`

A weave-root symlink out of step with what `rwv activate`'s
surfacing step would put there — the finding and `--fix` read the same
predicate, so they agree on what "in step" means. Most of what it reports
`--fix` (or `rwv activate` / `rwv materialize`, which run the same step)
resolves outright, because the divergence is exactly what a fresh pass already
corrects.

A lock file a tool wrote at its weave-root path instead of through the link is
the exception to report-only real content: `--fix` takes it into the project
and restores the link. A project's copy that was changed is kept as a restore
point first; where it can't be, both copies are named and neither is touched.

A link at a name the active project no longer declares is fixable when the
project's ledger records that `rwv` surfaced it: `--fix`, and the next verb
that surfaces the project, removes it and names it. A file or folder of yours at a
link's path stays and is report-only. So is a link that leads anywhere but
where `rwv` would link and that no project's ledger records, whether its name is
declared or not: it is one you made. The verbs that surface the project name
what stands in a link's place and make every other link.

**What to do:** `rwv doctor --fix` resolves anything it reports as fixable.
For an unrecorded link at a name the project no longer declares, run `rwv
materialize --remove-undeclared-links`, which unlinks exactly the names the
finding named — the files they pointed at are untouched either way.

### `config-rejected`

`rwv.toml` asks for something the workspace cannot satisfy — a name two
sections claim, a declared file that is not there, a member topology the
ecosystem tool rejects, two rival integrations both enabled.

The config parsed and rwv understood the request; what it names is not
available. That is the boundary this kind draws: a value rwv could not read at
all never reached a predicate, so nothing was asked and nothing here applies.

**What to do:** change the declaration so it asks for something that exists. The
message prints each command that does, with the value it leaves:
`rwv integration set <name> <key> <value>` for a setting in an integration's table,
such as the `static-files` list without a file that is not there or the
`cargo-workspace` `exclude` list with a repo that declares its own workspace, and
`rwv workweave set-link` for a name the `[workweave]` `link` list and
`static-files` both claim. For two rival integrations, turn one off with
`rwv integration set-enabled <name> false`; the message names both. Never
auto-fixed: rwv cannot tell whether the declaration or the workspace is the part
you meant.

### `malformed-settings`

An `[integrations.<name>]` block in `rwv.toml` does not read as the settings
that integration declares — a value of the wrong type, most often. The finding
carries the deserializer's own account of it, which names the field and the
type it expected.

Separate from `config-rejected`, and the distinction is the one worth knowing:
there, rwv understood the request and the workspace could not meet it; here no
value was recovered at all, so nothing was asked and no predicate ran. The two
have different remedies — one moves the workspace, the other fixes a typo —
which is why they are two tokens.

Always `safe_to_fix: false`. The repair is an edit to a file you hold the pen
on, and the only repair `--fix` has for this project regenerates from the very
settings that did not read — so it is withheld rather than attempted and
reported as failed. The other verbs stop on the same block, each naming it and
the field: `rwv materialize` refuses before its first step, changing nothing;
`rwv member add`, `rwv member remove`, `rwv member set-role` and
`rwv update --remote` refuse and leave `rwv.toml` unchanged; and `rwv activate`
refuses and leaves the root as it is.

Everything that integration would otherwise have reported for this project is
missing from the run alongside it. A hook that cannot read its own
configuration has nothing to say, and this finding is rwv saying so rather
than reporting a healthy project.

**What to do:** correct the field the message names, or delete it to take the
default. Then re-run `rwv doctor` — the findings that were suppressed while
the block was unreadable will appear.

### `member-incompatibility`

The one kind that carries fields rather than only
a tag, because the facts its predicate established are what the remedy
turns on: `path` (the managed file holding the value), `key`, `on_disk`,
`required`, and `required_by` (the member file carrying the requirement).
Doctor is the standing observation arm for it, and `rwv update --remote` reports
the same finding at the moment it creates one. Neither gates: nothing refuses on
it, and `--fix` cannot repair it — rwv seeded the key once and never
overwrites it, so this is not drift.

**What to do:** raise the value at `key` in `path` to what `required` names,
or change the member at `required_by` so it stops requiring it. Which of the
two is right is a policy question about your weave, which is why rwv reports
the observation and stops.

### `derived-state-stale`

The standing form of the note `rwv sync` prints once.
Beside the digest of each lock file, rwv records digests of what it was made
from: of `rwv.toml`, the members, whether each is a `reference`, and the settings
of the integration that makes the file; of `rwv.lock`, the pins. A comment, a
`history`, or any other key that no lock file is made from leaves it current.
So whether a lock file still follows from this checkout is answerable at any
later moment from present state alone: nothing is regenerated to compare
against, no other workspace is consulted, and no history is kept. A workweave
answers for itself.

An entry that records no inputs reads as stale: rwv accepted those bytes
without recording what produced them, so it cannot verify they still follow
from current inputs, and the next generation rewrites the entry in the attested
shape.

On `--json` this finding also appears in the `advisories` array, in the same
`{kind, remedy, inputs}` shape `rwv sync --json` emits, with `kind` spelled
`derived-state-stale`, so an agent branches on one vocabulary rather than two.
`inputs` names the paths that moved, and is empty exactly when the entry
records no inputs to compare.

**What to do:** run `rwv materialize`.

### `disabled-integration-artifact`

An integration is disabled for this project, but content it authored is still
on disk.

This is the one kind `--fix` has no arm for at all,
and the omission is the design rather than a gap. Disabling an integration
withdraws the justification for what it authored but not the content: the marked
region in your hybrid file, the lock file it generated, and the weave-root
symlinks that surfaced both are all still there. The state disablement implies
is their absence, and reaching it means deleting — so the finding names
`rwv materialize`, which removes each artifact by its own cleanup shape (a
marked region is stripped out of the file and your content stays; a file rwv
wrote whole is removed; the surfacing symlinks go with them). `--fix` stays out
because turning an integration off must not put deletion one flag away.

Nothing you authored is ever named here. An artifact is attributed to an
integration by rwv's own ownership evidence on disk — the `managed by rwv`
marker for a region, and for a lock file the marker on the workspace file that
made rwv its author — so a hand-authored `Cargo.toml`, and the lock beside it,
are yours and stay yours. `static-files` never appears: it surfaces files you
committed and authors none.

**What to do:** re-enable the integration if the disablement was a mistake, or
run `rwv materialize` to remove what it left. Doing nothing is also stable —
the finding is a warning and does not change doctor's exit status.

### `integration-failed`

An integration's hook returned an error; the runner captured it so the
remaining integrations could still run.

The kind of last resort. A hook that fails with an error carries no kind of its own,
so this is the only tag the runner can put on what it caught, and the message
is the whole of what the operator gets. A condition that has a remedy worth
naming is reported as a finding under its own kind instead —
so seeing this one means either an environment failure rwv has nothing to say
about, or a condition that has not been given its kind yet.

**What to do:** read the message; the hook that failed is named in
`integration`. There is no generic repair, and `--fix` re-runs the same hook.

### `core-finding`

Raised by doctor itself while driving the integrations. On the wire this
appears only under `--fix`, which `--json` has no form of — see the
disjointness rule above.

Two shapes reach it. Under `--fix`, a repair rwv attempted and could not
complete. In the default text output, the roll-up lines that stand in for a
class of core findings whose per-item detail is behind `rwv doctor --json`.

**What to do:** whatever the finding it stands for calls for — the entry is
above, on the `violations` half of this page. For a roll-up, take the per-item
detail from `rwv doctor --json` first.
