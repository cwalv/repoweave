# Recover work an abort, a delete or a reset discarded

Before a verb discards a commit or an uncommitted edit you consented to lose, rwv keeps it as a **restore point**: a ref in the repository that holds what no branch reaches. One flag is the exception: `--discard-unpublished` lets go of what a submodule or a clone inside a checkout holds, edits included, for good. Find what was kept, read it, and put back what you want:

```bash
rwv restore-point list
rwv restore-point show github/example/other-lib <name>
rwv restore-point restore github/example/other-lib <name> -- NOTES.md
```

`list` names each repository that holds one and each restore point's `<name>`. Restore points are made by `rwv abort`, `rwv workweave delete --discard-uncommitted` and `--discard-unlanded`, `rwv branch delete --discard-unlanded`, `rwv pull --reset-to-upstream`, `rwv update --remote --reset-to-upstream`, and `rwv fetch` when a remote rewrote a branch; `rwv explain restore-point` lists them all. A restore point stays until you drop it: no verb drops one on its own.

## Find what was kept

```bash
rwv restore-point list
```

```text
github/example/other-lib
  web-app--notes/39421226a03a -> 39421226a03a
    39421226a03a rwv restore-point of the working copy
    8f546aa4accc rwv next-commit record
```

A restore point is named `<branch>/<id>`: the branch it backs up and an id ending in the abbreviated commit it holds. Under each, the commits it holds that no branch reaches, newest first; that list is what is lost if you drop it. `list` reads refs as last fetched and contacts no remote. The verb that kept the work printed the name, and an abort's printed line carries the `rwv restore-point show` command for its slots, as [Resume or abort a mid-op sync](./resume-or-abort-mid-op-sync.md#get-back-what-abort-kept) shows.

## Read it

```bash
rwv restore-point show github/example/other-lib web-app--notes/39421226a03a
rwv restore-point show github/example/other-lib web-app--notes/39421226a03a -- NOTES.md
```

Without a path, `show` lists each path the restore point holds that differs from what stands, and how (`absent here`, `the file differs`). With `-- <path>`, it prints that version as it was kept. An abort's slot is one deep, so `rwv restore-point show <repo> <name> --history` lists each earlier value it held.

## Put files back

Work that was uncommitted when it was discarded comes back by path:

```bash
rwv restore-point restore github/example/other-lib web-app--notes/39421226a03a -- NOTES.md
```

The restore first keeps what stands as a new restore point (`kept-before-restore`), so it never costs you what is there now, then writes each path named. `--whole` instead puts back every file and next-commit version the restore point holds; see `rwv explain restore-point`.

## Put commits back

A restore point that holds commits, such as the tip of a branch `rwv branch delete --discard-unlanded` deleted or the project branch `rwv pull --reset-to-upstream` moved, comes back as a branch. Name a branch at the commit `list` shows, with the VCS (for git, `git -C <repo> branch <name> <commit>`):

```bash
git -C github/example/other-lib branch spike e665fd593315
```

The branch reaches the commits again, so the restore point is `[redundant]` and the next `rwv restore-point prune` drops it.

## Drop what you no longer want

```bash
rwv restore-point drop github/example/other-lib web-app--notes/39421226a03a
rwv restore-point prune
```

`drop` removes the restore points you name, with their history, and refuses one that is the only home of versions rwv kept for you, such as edits set aside, naming `--dropping-kept-versions` as the spelling that drops it anyway. `prune` fetches every remote of the project's repositories, then drops each restore point that is `[redundant]`: a branch or remote-tracking branch now reaches everything it holds. It never drops one holding a commit no branch reaches. Neither drops a restore point whose loss would leave a commit that a lock pins unreachable, and neither runs while an operation is in progress.

## Related

- [Resume or abort a mid-op sync](./resume-or-abort-mid-op-sync.md) — what `rwv abort` keeps, and its slots
- [Create a feature workweave](./create-feature-workweave.md) — discarding a workweave
- [Destructive operations](../explanation/destructive-operations.md) — which verbs discard, and what each keeps first
- `rwv explain restore-point` — every verb that makes one, the pin rule, and the JSON schemas
