# Every `rwv.toml` change has a verb

> **Implementation, not interface.** Nothing in this document is a stable
> surface: the structures described here may change without notice, and
> operating on them directly — with shell tools, file edits, or git commands
> against rwv-managed state — is not supported. Operations on or between
> workweaves go through rwv verbs. If you need an operation no verb provides,
> that is a UX gap: file it rather than working around it at the file level.

The verb is the easy path, and a hand edit is always recoverable. Every change
to `rwv.toml` has a verb, and using it is easier than editing the file. The file
stays simple enough that an operator can edit it, and the next verb converges
whatever a hand edit left. No state needs a hand edit to reach it or to repair
it. Operator pages teach the verb, say that a hand edit is recoverable, and never
teach the hand edit as the workflow.

## The changes and their verbs

| Change | Verb |
|---|---|
| add a member | `rwv member add` |
| remove a member | `rwv member remove` |
| a member's `url` | `rwv member set-url` |
| a member's `branch` | `rwv member set-branch` |
| a member's `role` | `rwv member set-role` |
| a member's `recurse-submodules` | `rwv member set-recurse-submodules` |
| a member's key, to the path its url places it at | `rwv member place` |
| a member's key, to another path | `rwv member remove`, then `rwv member add --adopt <path>` |
| a member's `type` | none: `git` is the one value, so there is nothing to change it to |
| the top-level `history`, or a member's | `rwv branch set-history [--repo <path>]` |
| `[integrations.<name>]` `enabled` | `rwv integration set-enabled` |
| any other integration key | `rwv integration set`, `--unset` to remove it |
| `[workweave]` `link`, `copy` and `disposable` | `rwv workweave set-link`, `rwv workweave set-copy`, `rwv workweave set-disposable` |
| a hand edit of any of these, committed | `rwv lock --commit` |
| member-entry keys an earlier release wrote, and the retired `[lock]` table | `rwv doctor --fix` |
| a key the file holds that this rwv does not take, in any table | `rwv doctor --fix --drop-unknown-keys`; plain `--fix` leaves it, as a newer rwv may have written it |
| an entry at a workweave's root that nothing declares disposable, standing in the way of retiring it | `--discard-unrecognized` on `rwv workweave delete` or `rwv land --continue`, asked for per run; the standing answer is the `disposable` list, written by `rwv workweave set-disposable` |

## Where advice may still name an edit

`tests/source/manifest_edit_advice_test.rs` fails on advice that sends the
operator to edit `rwv.toml`, and names each place that may: resolving the text a
stopped merge left in `rwv.toml`. That edit is the conflict's resolution, not a
change a verb could make for the operator, and `--keep` is the verb where the
choice is between the two sides' values.
