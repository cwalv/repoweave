# Destructive operations: enforcement

> **Implementation, not interface.** Nothing in this document is a stable
> surface: the structures described here may change without notice, and
> operating on them directly — with shell tools, file edits, or git commands
> against rwv-managed state — is not supported. Operations on or between
> workweaves go through rwv verbs. If you need an operation no verb provides,
> that is a UX gap: file it rather than working around it at the file level.


The policy an operator sees is in [`../explanation/destructive-operations.md`](../explanation/destructive-operations.md). This page is the source rule that holds it.

## How the policy is enforced

`tests/source/destructive_ops_audit_test.rs` scans `src/` for a fixed list of
destructive patterns:

- `"--hard"` (git reset)
- `remove_dir_all` / `remove_file` (filesystem)
- `"-D"` (git branch force-delete)
- `"worktree", "remove"` (git worktree)
- `--force-with-lease=` (git push, leased to a tip)
- `"checkout"` (git checkout — may overwrite when forced)
- `"update-ref"` (ref surgery)

Each hit must appear in the test's `ALLOWLIST` with an exact count and
a justification that names which precondition (rule 1) protects it,
which named override bypasses it (rule 2), and how discards stay
recoverable (rule 3). The test fails the build when:

- A new call site appears without an allowlist entry.
- An existing site moves or duplicates without the count being
  updated.
- A forbidden pattern shows up (`"clean"`, `"stash"`, `"filter-branch"`,
  `"checkout", "-f"`, `"reflog"` — destruction vectors rwv has no
  audited use for).

The test header in `tests/source/destructive_ops_audit_test.rs` keeps the
operational summary — what the patterns are, what the allowlist
contract is, and how to update it when a call site moves. This
contributing page owns the *policy*; the test header owns the
*enforcement mechanics*.

## Adding a new destructive call site

When a PR introduces a destructive call:

1. **Name the precondition.** Put the refusal check in a function
   whose name describes the condition (`refuse_if_dirty`,
   `refuse_if_unmerged_commits`). Inline checks are acceptable when
   the condition is one line; multi-line checks belong in a function.
2. **Wire the override consciously.** If a named override flag is
   allowed to bypass the precondition, the refusal output must list
   what would be lost, and the verb's clap-derive doc on that flag
   must describe what consent is being granted.
3. **Add a savepoint or a backup.** For ref surgery and `git reset
   --hard` paths an operation can be aborted out of, write a
   `refs/rwv/pre-op/<op-id>` ref before the destructive write and wire
   the abort path to consume it. For a discard the operator consents to,
   make the backup first through the seam's backup operation and take
   the witness it returns: the proof that destroys a branch runs the
   backup itself, so a discard without one does not build.
4. **Update the allowlist.** Add an entry to `ALLOWLIST` in
   `tests/source/destructive_ops_audit_test.rs` with the file name, pattern,
   count, and a one-paragraph justification that names the
   precondition (rule 1), the override behavior (rule 2), and the
   recovery path (rule 3).
5. **Update the verb's reference doc.** The verb's
   `docs/reference/explain/<verb>.md` should mention the destructive
   path and what protects it — the operator-facing half of the
   contract.

The reviewer's checklist mirrors the rules:

- Is there a precondition that *refuses*, named in source?
- Does the refusal enumerate what would be lost?
- If a named override bypasses the precondition, is the loss-list shown
  unconditionally before the bypass?
- Is a savepoint written if the operation can be aborted, and a backup
  made first if the operator consents to the loss?
- Is the allowlist entry concrete enough that a future contributor
  reading it can audit the site without re-deriving the policy?

## Policy and enforcement

The policy is two things at once:

- An **operator promise**: rwv won't silently destroy your work. Every
  destructive path is gated; every override is informed; every
  discard is recoverable where the mechanism allows it.
- A **source rule**: adding a destructive call site without
  satisfying the three rules of the policy fails the build, and the
  enforcement is intentionally noisy at the commit that introduces
  the site.

The two halves cannot drift. Stating the policy here and having the
test header point here keeps one source of truth for both audiences.
The test header still carries the enforcement mechanics (the pattern
list, the scan algorithm, the allowlist contract) — the shape of the
verifier — while this page carries the *why* and the *shape of new
call sites*.
