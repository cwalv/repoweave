# Move a weave

Move or rename the directory that holds a weave, or restore it from a restore point at another path, with an ordinary `mv`. Moving the weave root, or the directory that holds both it and its workweaves, leaves records that name the old place: each workweave's marker, the project clone's list of workweaves, the links git keeps between a workweave's checkouts and the clones they came from, and the paths of an operation left parked. One command run from the moved weave root carries all of them:

```bash
mv ~/code/weave ~/src/weave
cd ~/src/weave
rwv doctor --fix
```

`rwv doctor` before the repair reports the workweaves it will carry as `stale-registry-entry` and `foreign-primary` findings. `rwv doctor --fix` reattaches each workweave's checkouts to the clones that register them, records where the workweave and the root now stand, writes the marker anew, and rewrites the paths a parked operation or its lease names under the old root. It prints one `[fixed]` line per workweave it carried.

A verb run inside a workweave before the repair refuses, because the workweave's marker names a root that is gone. The refusal names `rwv doctor --fix`; run it from the new root, as above, not from inside the workweave.

## What the repair finds

The project clone's list of workweaves is what claims a workweave: the repair carries one that list records, at a directory that still bears a marker of that project and name. It looks for the directory at the recorded path, then at the same place relative to the moved root, then at the same place relative to the directory that held the root, which covers moving the root with its container.

A root that still exists as a weave is another workspace. A workweave whose marker names it is left alone, so a copy of a workweave made for another machine is never mistaken for a move.

A workweave moved by itself, away from the container its weave scans, is reported by `rwv doctor` and found again with `rwv doctor --fix` run inside it.

## Remote urls

A `file://` address that lies under the old root, such as a member whose remote is a sibling clone or the project's own records remote, moves with the weave: the repair re-points the remote in the clone's configuration and sets the url in `rwv.toml` and `rwv.lock` as `rwv member set-url` does, and prints a `[fixed]` line for each. A `file://` address outside the old root names a place the move did not touch, so it stays; the repair names it, and `rwv member set-url <repo> <url>` re-points it if that place moved too.

The old root is read from the workspace state each project keeps, which records the weave root it was last written at and moves with the weave, and from the workweaves the repair carries. Any verb that records the weave's alignment (`rwv update`, `rwv switch`, `rwv workweave create`) and every `rwv doctor --fix` writes it, so a weave that has run one before the move carries its urls even with no workweave. A weave that has run none has no record of where it was; its remote urls are re-pointed with `rwv member set-url`.
