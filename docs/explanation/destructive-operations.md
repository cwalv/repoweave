# Destructive operations

Every rwv call that can destroy user work — git history rewrites,
working-tree clobbers, branch force-deletes, file or directory deletion
— is held to one policy: a precondition that refuses, a named override that states what
it destroys, and a recoverable discard.

## What authorizes a destruction

rwv destroys a ref only under a warrant proving that nothing becomes
unpreserved: the deletion rule's landed clause after a pruning fetch (every
commit on the branch is reached by the branch it lands into, and no live lock
pins a commit only it reaches), a restore point holding what the ref held, or a
named consent. Who made a ref is not recorded and is never a reason: rwv
deletes by what a ref holds, not by who created it. An override that loses
nothing may waive several refusals at once; one that destroys names each repo
it destroys in. A member's attachment follows the checked-out branch's mode,
and only an aligning verb changes it, only when clean and never leaving
anything unpreserved. rwv moves a branch off a fast-forward only to its own
upstream, by name, keeping a restore point.

## The policy

Three rules, in order of priority:

### 1. Satisfy the precondition or stop

Every destructive call sits behind a **named precondition that refuses**.
The precondition is checked, and if it fails, the operation refuses
loudly — no silent fallback, no degraded mode, no "best effort". The
operator either resolves the condition themselves or invokes the
operation again with the precondition's named override (rule 2).

The precondition is *named* — present in the source as a function or a
clearly-labeled inline check — so a reviewer auditing the call site can
verify the gate matches the destruction it guards. Anonymous guards
("if not dirty …") drift; named ones survive refactors.

Examples in the current tree:

- `rwv workweave delete` judges everything that would go, a manifest member's
  checkout or not, before it removes any of it: uncommitted changes, commits only a
  detached HEAD holds, repositories inside, and entries nothing declares
  disposable. Each refusal names what it found and the way on. Of its override
  flags, `--discard-uncommitted` and `--discard-unlanded`
  keep what they consent to losing as a restore point first (rule 3). A branch of the
  workweave that has not landed is not deleted at all: the deletion rule keeps
  it, and `--discard-unlanded` is the override that backs it up and deletes it.
  All of it goes in one step, or none of it, and what somebody saves there meanwhile
  stays.
- `rwv land --retire` applies the same checks and the same rule, with no
  override. What a commit would settle refuses before the landing; over anything else the
  landing is done and the workweave is left, with status 3.
- `rwv branch delete` deletes a branch only when everything on it has landed on
  the branch it lands into and no live lock pins a commit only it reaches;
  `--discard-unlanded` lifts the first of those after a restore point, and nothing
  lifts the second.
- `rwv member remove --delete` takes the member off the list and deletes its
  checkout only where nothing is only in it and nothing needs it. Else the checkout
  stays, with [what holds it](../reference/cli.md#what-holds-a-checkout) named; no
  flag lets it go.
- `rwv workweave delete` and `rwv land --retire` refuse over a repository nested in a
  checkout, a submodule's or a clone somebody put there, that holds commits or edits no
  remote has. `--discard-unpublished` lets that go, listing it, and keeps no restore
  point: it would go with the store. It is the one flag of these verbs by which edits go
  for good, and only those in a nested repository; `--discard-uncommitted` never
  reaches into one.
- `rwv sync --reset-to-target <repo>` moves only the repo it names, refuses
  one with uncommitted changes, a declared branch, or a branch another weave
  branch lands into, and keeps the tip it leaves as a restore point, listing the
  work it drops with the commands that copy it back.

### 2. Named overrides are narrow and informed

When the operator invokes a destructive operation with a named override
flag, they must have been shown — or have had the chance to be shown —
what would be lost. "Informed" means:

- The output of the refusing path lists the specific lost-work items
  (which commits, which files, which dirty paths). The operator running
  the operation once without the override, reading the refusal, and
  re-running with the override has seen the loss list.
- The override flag is documented at the verb's CLI surface with a short
  one-line description of what consent is being granted. Hidden or
  undocumented override flags are not informed consent.
- Adding a new override-gated destructive path requires extending the
  refusal output to enumerate the loss, not just signaling that
  something is at risk.

**The house rule:** an override flag is named for the precondition it
waives, so the operator consents to a specific consequence rather than
a category. For a destructive override the consequence is a loss, so
the flag states what it destroys — `--discard-unlanded` names the
exact loss; the operator reading it knows what they are signing. That
is the destructive instance of the rule, not a separate rule: the same
naming discipline covers non-destructive gates too (`clone
--allow-non-empty-dir` names the bootstrap precondition it waives, not
a loss), with no exemption class needed to cover them.

Each named override is narrow — it bypasses one named precondition at a
time. It does not turn into "disable all checks" — each precondition
that an override bypasses is enumerated at the call site.

`push --overwrite <repo>` follows the rule: it names the repo whose push
branch it replaces, not a mode. It replaces only a diverged push branch of
a branch nothing declares, keeps the remote tip as a restore point first, and is
leased to that tip, so a remote that moved since the fetch refuses it. Where
the local branch never held that tip, it lists the commits and their authors
and asks for the tip by name, `--overwrite <repo>=<id>`.
rwv has no blanket force: `--force` on any verb is refused, and each
refusal names the flag for the one loss it would cause.

### 3. Discards stay recoverable

Discard-by-design operations — `rwv abort`, `rwv sync --reset-to-target`,
`rwv workweave delete --discard-uncommitted` and `--discard-unlanded`,
ref surgery during phase replay — must keep what they discard
recoverable where possible, and the operation's documentation must
say where. Two mechanisms do it, one per kind of discard.

**Named starting states** cover what an operation itself moves. Ref surgery
operations write a ref under `refs/rwv/pre-op/<op-id>` for each ref they
may move, pointing at its pre-operation state before any destructive write
(a checkout's names the branch it is on) —
under `refs/rwv/pre-op/<op-id>-target` in a `land` target's repos, which
share a ref store with the source's. The ref is tied to a specific
operation id, and `rwv abort` knows how to roll back to it. A starting state
lasts one operation.

**Restore points** cover a discard the operator consents to, and what
`rwv abort` discards. A restore point is a ref
an rwv verb makes before any step that would leave a commit or an
uncommitted edit unpreserved — reached by no branch, no remote-tracking
branch and no other restore point. It lives under `refs/rwv/backup/<branch>/<id>`
(`<branch>` is `HEAD` for a detached HEAD), outside every namespace a
user ref lives in, and `rwv restore-point list` shows it with the commits only
it holds. These discards make one first:

- `rwv workweave delete --discard-unlanded` and `rwv branch delete
  --discard-unlanded` keep each branch tip they delete that has not landed,
  and what a detached HEAD holds that no branch reaches;
- `rwv workweave delete --discard-uncommitted` keeps the edits of each
  checkout as a commit on its HEAD (untracked files included, ignored
  ones not), then the restore point ref;
- `rwv abort` keeps the tip it resets a branch from, wherever that tip
  holds a commit no other branch reaches, and the working copy it discards
  in a checkout of either workspace of the operation (an ignored file it
  would overwrite included), whoever made either. It keeps them in one slot
  per branch and one per checkout, which the next abort overwrites: the
  bar of a single-repository reset, whose last discarded tip the VCS also
  keeps one deep.

The restore point is written first and the delete or the reset runs only once it
exists: a restore point that cannot be written stops the verb with nothing
changed.

A restore point stays until it is dropped. `rwv restore-point drop <repo> <name>...`
drops the named restore points of one repo, `--all` instead of names drops all
of them, and `rwv restore-point
prune` drops those a branch or remote-tracking branch reaches in full,
after a pruning fetch. Both obey the **pin rule**: nothing is dropped
that would leave a commit some project's live lock pins reached by no
branch, no remote-tracking branch and no restore point — in any project of the
weave, not only the one the verb runs in. The refusal names the locks.

Operations that *cannot* leave a recoverable artifact — e.g., disk
removal of a fully unreferenced workweave directory after every
precondition has confirmed the work is merged — say so explicitly in
the verb's documentation. The bar for "cannot" is high: a missing
starting state is a defect, not a tradeoff.

## Related

- [shared-refs-drift](./joints/shared-refs-drift.md) —
  the safe-class / live-class classifier that gates several of the
  preconditions above.
- [sync-semantics](./joints/sync-semantics.md) — the
  phase model that the `refs/rwv/pre-op/<op-id>` starting state protects.
- [`rwv restore-point`](../reference/cli.md#rwv-restore-point) — listing, dropping and
  pruning restore points.
