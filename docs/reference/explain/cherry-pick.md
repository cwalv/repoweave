# rwv cherry-pick

## Purpose

Port one project commit onto the checked-out feature: what the commit
introduced is applied as new commits in each repo it moves. To port a fix
into a line, run it in a feature whose target is that line, then land the
feature with `rwv land`. A declared branch refuses as `target` `no target`,
naming `rwv branch create <W>` and `rwv workweave create <ww>`, which open a
feature onto it.

The commit's `rwv.lock` is read against its parent's; a merge commit is read
against the parent `-m <n>` names. Every refusal is judged before anything
moves, and all of them are reported together. Then, under an op record:

1. **Members.** Each `owned` or `fork` member whose pin the commit moves
   forward gains, on its branch here, copies of the commits the new pin
   reaches and the old one does not, less those this branch already holds,
   itself or as a copy whose change is the same (one made before the commit
   was rebased), oldest first; each copy records the commit it copies. A copy
   that comes out empty is dropped and reported. Where the old pin reaches
   commits this branch holds neither itself nor as such a copy, the port does
   not bring them: they are reported `not ported` with the old pin (`base_not_held` under `--json`),
   to port first by the project commits that pinned them. Where the new pin is a merge whose
   parent `-m` names is the old pin, that merge is copied against the same
   parent instead, so a landing made by merge ports whole. Each `dependency`
   or `reference` member is never copied: its new pin is carried by name,
   and a pin here that already reaches it is kept.
2. **The project commit** applies the commit's project files other than
   `rwv.lock`, with the relock: each copied member's new tip, each carried
   pin, and each `--except` member's checked-out tip. It keeps the commit's
   message and author and records the commit it mirrors. A commit leaving
   nothing to port makes no commit, so a rerun after a completed port
   changes nothing.
3. **Alignment.** Every member is aligned as `rwv update` aligns it, to the
   lock just committed.

**Entries are never ported.** Each change the commit made to a member entry
(its declared branch, url, role, `history` or `recurse-submodules`, or the
member added or removed) or to the top-level `history` is reported
`not-ported`, with the parent's value, the commit's and this branch's, and the
setter that would port it. This branch keeps its own. The other top-level
tables, `[integrations]` and `[workweave]`, port as content.

## Refusals

| Axis | State | When |
|---|---|---|
| `target` | `no target` | the checked-out branch is declared, not a feature |
| `name` | `no-such-branch` | the revision names nothing in the project repo |
| `port` | `mainline` | a merge commit without `-m`, an `-m` naming a parent the commit lacks, or an `-m` on a commit that is no merge |
| `port` | `merge in range` | the commits a member's copy would make hold a merge |
| `port` | `backward` | the commit moves a member's pin backward, a diverged change included |
| `port` | `not listed` | the commit moves a member this branch does not list |
| `pin` | `unreachable` | the commit or its parent pins a member commit this clone lacks |
| `pin` | `not on declared branch` | a carried pin is on neither the member's declared branch nor its upstream |
| `pin` | `ahead`, `unpinned` | a member the port copies onto is not at this branch's pin |
| `pin` | `backwards` | an `--except` member's tip does not descend from its pin here |
| `edits` | `dirty`, `mid-operation` | a repo the port moves holds uncommitted changes or an operation in progress |
| `edits` | `rwv.toml or rwv.lock uncommitted` | the project repo's lock files hold uncommitted changes |
| `alignment` | any | a member the port copies onto, or one `--except` names, is not where the branch expects it |

Each `port` refusal for a member lists what its change holds and prints its
port by hand, then the rerun with `--except <m>`, which leaves that member out
and records it as it stands. `inapplicable-flag` refuses an `--except` naming
a repo the commit does not move, and `untracked-collision` a file the commit
writes into the project repo that stands there untracked.

A conflict stops the port with its op record kept (`op-parked`): resolve and
mark it resolved in the checkout named, then `rwv cherry-pick --continue`, or
`rwv abort` to put every repo back. At a stop in the project repo `rwv.toml`
holds this branch's entries and the ported tables; where git conflicted on a
ported table both sides changed, it holds this branch's tables and the stop
shows the commit's, to set as wanted and mark resolved. Where the VCS merged such a
table's text with no conflict, the text is compared with the merge of both
sides' values (the commit's parent, this branch's tip and the commit) in each
key at most one side changed, a key both changed keeping the VCS's text; where
it does not parse or differs, the port stops with `rwv.toml` in conflict and the
VCS's text merge in place, untouched, listing what differs. A table only one side changed is
taken by value, and entries and `history` are never ported, so neither is
compared. The stop stands until `rwv cherry-pick --continue --keep text-merge` marks
that text merge resolved as the VCS made it, or `--keep working` marks
`rwv.toml` as it stands in the working copy resolved; nothing marked resolved
by hand settles it. `rwv abort` puts every repo back. A step the VCS refuses once the port has started (an untracked file in
a member's way, a hook) also holds the op (`op-parked`), naming what failed.

`--continue` rechecks every repo the port moves before it moves anything: a
member on another branch than the one the port copies onto refuses
(`head-not-on-branch`). A commit made by hand on a branch during the stop is
taken in, as every `--continue` takes one in: the port copies on top of it,
and `rwv abort` keeps it in the branch's slot before it puts the branch back.
An `--except`
member is judged again at its tip, so a hand port finished during the stop is
recorded where it ends.

## Invocation

```
rwv cherry-pick <project-rev> [-m <n>] [--except <repo>]... [--json]
                [--project <name>]
rwv cherry-pick --continue [--keep <text-merge|working>]
```

- `-m <n>` — pick a merge commit against its parent `n`, from 1.
- `--except <repo>` — leave this member out of the port; its checked-out tip
  is recorded, forward only. Repeat per member.
- `--json` — emit machine-readable output (see Output below).
- `--project <name>` — operate on this project instead of the active project.
- `--continue` — resume a port a conflict stopped; every parameter comes from
  the op record.
- `--keep <text-merge|working>` — with `--continue`: settle the stop where the
  VCS's text merge of `rwv.toml` differs from the merge of both sides' values.
  `text-merge` keeps that text merge, `working` keeps `rwv.toml` as it stands
  in the working copy. Typed at any other stop it refuses.
- `--allow-conflict-markers <path>` — with `--continue`: accept the
  conflict-marker lines a file marked resolved holds in this path of a repo, as
  a file that holds such lines on purpose does. Repeat per path. Without it, a
  file marked resolved that still holds a marker refuses the resume.
- `--abandon-interrupted` — with `--continue`: end each write the operation
  began that a kill or a failed step cut short and that can no longer be
  finished, because the checkout moved since. The checkout is left as it
  stands, what the write held is kept as a restore point (`rwv restore-point
  list`), and the operation goes on.

Run `rwv cherry-pick --help` for the full clap surface.

## Output

Text output is one line per member copy (`copied <id> as <id>`) and per
dropped copy, one `not-ported` block per entry change with its setter, the
lines `rwv update` prints for the members it aligns, and a closing
`<project>: ported <id> as <id>`. With nothing to port it says the branch
already holds what the commit introduced.

Under `--json`, output is one pretty-printed envelope:

```
{
  "$schema": "<url>",
  "rev": "<id>",
  "members": [ { "path": "...", "copied": [ { "from": "...", "to": "..." } ], "dropped": [], "left_out": [] } ],
  "carried": [ { "path": "...", "from": "...", "to": "..." } ],
  "excepted": [ { "path": "...", "tip": "..." } ],
  "not_ported": [ { "entry": "...", "field": "...", "parent": "...", "rev": "...", "here": "..." } ],
  "base_not_held": [ { "path": "...", "pin": "<id>", "commits": [ "<id>" ] } ],
  "commit": "<id>",
  "complete": true,
  "refused": [ ... ]
}
```

Schema:

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.0/docs/reference/schemas/cherry-pick.json (`rwv explain cherry-pick --schema` prints it in full)

## Exit codes

- `0` — the port completed, or there was nothing to port.
- `1` — it refused before anything moved, or a conflict stopped it with its
  op record kept.

## Examples

Port a fix from `main` into a feature off `stable`:

```
rwv cherry-pick 4f2a9c1
```

Port a landing made by merge, against its first parent:

```
rwv cherry-pick 4f2a9c1 -m 1
```

Port a commit whose `lib` range was copied by hand:

```
rwv cherry-pick 4f2a9c1 --except github/o/lib
```
