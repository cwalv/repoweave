# When something goes wrong on jj

For a build of rwv with [the jj engine](../reference/jj-engine.md). Find what you see, and run what stands below it. If you are not sure, begin with these two, which change nothing:

```bash
rwv status
rwv undo --list
```

| You see | Go to |
|---|---|
| The command went through, and you did not want it | [Take the last command back](#take-the-last-command-back) |
| `undo-ambiguous`, `undo-blocked`, `not-undone` | [`rwv undo` refuses](#rwv-undo-refuses) |
| `stopped on a conflict`, `land hit conflicts`, or `land in progress` | [A command stopped on a conflict](#a-command-stopped-on-a-conflict) |
| `alignment detached`, or git says `HEAD (no branch)` | [rwv says `alignment detached`](#rwv-says-alignment-detached) |
| `(conflict)` in `jj log`, or directories named `.jjconflict-…` in `git status` | [A commit is in conflict](#a-commit-is-in-conflict) |
| A repository went back after `jj undo`, and the others did not | [You ran `jj undo` after an rwv command](#you-ran-jj-undo-after-an-rwv-command) |
| `was cut short`, or the machine went down | [A command was killed](#a-command-was-killed) |
| `operation-on-other-engine` | [The other build began it](#the-other-build-began-it) |
| `the jj engine cannot take this repository` | [Repositories it does not take](../reference/jj-engine.md#repositories-it-does-not-take) |
| Edits or commits are gone | [Get discarded work back](#get-discarded-work-back) |

`tools--fix` below stands for your workweave's branch: the project's name, two dashes, the workweave's name.

## Take the last command back

In the place you ran it, the weave root or the workweave:

```bash
rwv undo --dry-run
rwv undo
```

The dry run names the command it would take back and what would change. Read that line first: without an id, `rwv undo` takes back the last command run **in this place**, which may not be the last one you ran.

After `rwv land --retire` the workweave is gone. Go to the weave root and run `rwv undo` there. If another command ran in the weave root before the landing, it refuses (`undo-ambiguous`), changes nothing, and prints an `rwv undo <id>` line for each of the two. Run the landing's. If it says `nothing-to-undo`, it prints the landing's line alone.

The workweave is made again, with its branch and commits. An undo is in the list too, and `rwv undo <its id>` does the command again.

`rwv undo` is for a command that finished. `rwv abort` is for one that stopped.

## `rwv undo` refuses

Nothing was changed. The refusal names every repository that is in the way.

- **`undo-ambiguous`.** The newest command ran in a workweave that is gone, such as one that landed with `--retire`. The refusal names it and the newest command run here, and prints the line for each. Run the one you mean.
- **A later landing or commit is on top.** Under `What stands in the way may be of one of these` it prints the `rwv undo <id>` of each later command. Run that first. A commit you made with git is not in the list; `rwv undo` does not take it back.
- **`origin/main has too`.** You pushed it, and others may have it. Take it out with a new commit: the refusal lists the landing's commits and prints the `rwv workweave create` line for a new workweave. Run `git revert` there, and land it.
- **`not-undone`.** The last command is one rwv does not take back, such as `rwv doctor --fix` or `rwv leave`. The refusal prints the line that takes back the one before it.

## A command stopped on a conflict

`rwv sync` or `rwv land` met a conflict and waits. To finish it, edit the file, mark it resolved with git, and go on:

```bash
git add file.txt            # in the repository that stopped
rwv land --continue         # in the workweave; or: rwv sync --continue
```

`jj st` no longer names a conflict once the markers are gone from the file. rwv still needs the `git add`.

To give it up, which puts every repository back as it was:

```bash
rwv abort
```

It keeps the edits you made at the stop, and prints the line that brings them back. [Recover from a sync conflict](./recover-from-sync-conflict.md) and [Resume or abort a mid-op sync](./resume-or-abort-mid-op-sync.md) have the rest, which is the same for both engines.

## rwv says `alignment detached`

`jj commit` and `jj new` made commits beyond your branch, and the branch stayed behind. rwv lands branches, so `rwv land` refuses, and prints the lines that bring your branch along. Run them, then the same command again:

```bash
jj -R <repository> bookmark set tools--fix -r <commit>
rwv update                          # in the workweave
rwv land
```

jj calls a branch a bookmark. `<commit>` is the last one you made. Edits you have not committed stay as they are, and a landing asks you to commit those first, as ever. Without a `jj` on your `PATH`, the first line is `git -C <repository> fetch . HEAD:refs/heads/tools--fix`, which does the same. In the project's own repository, `projects/tools`, the second line is `git -C <repository> switch tools--fix`.

If the commits do not stand on top of your branch, it prints `git branch <name> <sha>` instead. That keeps them on a branch of their own, and the next landing goes without them.

## A commit is in conflict

`jj rebase` does not stop on a conflict. It leaves it in the commit, and `jj log` marks that commit `(conflict)`. `git status` shows directories named `.jjconflict-…` as deleted, and `rwv status` says `edits unresolved`. Here `git add` alone does not solve it.

Edit the file until the markers are gone. Then, instead of `git add` and `git commit`:

```bash
jj squash                   # puts the answer into the commit in conflict
rwv update                  # in the workweave: back onto the branch
rwv land
```

If you have already put the answer into a commit of its own, bring your branch along, as [above](#rwv-says-alignment-detached), and run `rwv land`. It refuses, changes nothing, and prints a line that begins with `jj restore --from`. Run that line in the repository, then `rwv update` and `rwv land`.

## You ran `jj undo` after an rwv command

`jj undo` took back one repository's part. `rwv status` says `pin behind` there, and the branch no longer holds what was landed. Put that part back at once, before anything else:

```bash
jj redo                     # in the repository
rwv update                  # in the weave root
```

Then take the whole command back with `rwv undo`, if that is what you wanted.

## A command was killed

Run `rwv status` where you ran the command.

- **`land in progress`** or `sync in progress`: `rwv land --continue` (`rwv sync --continue`) finishes it, and `rwv abort` takes it back.
- **`rwv undo` was killed:** `rwv status` may name nothing. Run `rwv undo` again. It finishes the one that was cut short, or puts things back where something new is in the way, says which, and undoes nothing else. The next command that writes does that too.
- **`rwv workweave create` was killed:** created again, it refuses with `target-dir-occupied`, since a part of the directory stands. Look into the directory the refusal names, and delete it if nothing in it is yours. Then, in the weave root, clear what is left and create the workweave again:

  ```bash
  rwv doctor --fix
  rwv workweave create fix
  ```

  If it then says `name exists (tools--fix)`, the killed command had already made the branch in the repositories it names. Delete it in each with `git -C <repository> branch -d tools--fix`, and create the workweave again.

For anything else, `rwv doctor` names what is left and `rwv doctor --fix` repairs what it can.

## The other build began it

An operation that the jj build began ends only with the jj build. Install that again, run the `--continue` or `rwv abort`, and switch then. Do not discard the operation's record: it says what to put back. [Switch back to git](../reference/jj-engine.md#switch-back-to-git) has the order.

## Get discarded work back

What a command threw away on your word, such as `rwv abort` or `rwv workweave delete --discard-uncommitted`, is kept as a restore point:

```bash
rwv restore-point list
rwv restore-point show <repository> <name>
rwv restore-point restore <repository> <name> -- <file>
```

[Recover work an abort, a delete or a reset discarded](./recover-discarded-work.md) walks through it. After `rwv workweave delete`, `rwv undo` brings back the whole workweave, uncommitted edits included.

## Go back to git

If jj is what goes wrong, take it out of the clones and install the git build. Everything you committed and edited stays:

```bash
rwv leave --all
```

[Switch back to git](../reference/jj-engine.md#switch-back-to-git) has the steps before and after it.

## Related

- [The jj engine](../reference/jj-engine.md) — what differs from git, and how to switch
- [Stop using rwv](./stop-using-rwv.md) — `rwv leave` in full
- `rwv explain undo` — what an undo takes back, and what it leaves
