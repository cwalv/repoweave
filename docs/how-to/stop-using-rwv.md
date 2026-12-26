# Stop using rwv

Member repos are ordinary git clones, so you can work in them without rwv at any
time. `rwv leave` is for when you want rwv, and jj, out of them. Every branch,
commit, edit and stash that stands is kept, and a commit that only jj listed gets
a branch first.

Three things go for good: jj's log of operations, so `jj undo` and `jj op restore`
cannot go back; the edits you threw away, which jj still had, and with them commits
that only a `.jj` you deleted earlier had listed; and the `.jj` itself, also where
you used jj there before rwv. If you still want something back from jj's log, get
it before you leave.

## Leave one repository

From the primary weave, name it as `rwv.toml` does, or as `projects/<name>` for a
project repo:

```bash
rwv leave github/acme/lib
```

```text
github/acme/lib: 2 checkouts
  /home/me/weave/github/acme/lib
  /home/me/weave/.workweaves/tools--fix/github/acme/lib
  branch kept-3f1c09ab72de made for what only jj listed, now on it:
    3f1c09ab72de qpvuntsmwlqt parse the header once
left github/acme/lib: it needs neither rwv nor jj now
  /home/me/weave/github/acme/lib/.jj is removed
  /home/me/weave/.workweaves/tools--fix/github/acme/lib/.jj is removed
  jj's log of operations went with it, and the thrown-away edits jj still had: `jj undo` cannot go back now
the next rwv verb that writes in one of these repositories takes it up again
```

It takes every checkout of the repository, those in workweaves too. If anything
stands in the way it refuses, says what to do, and changes nothing. If a run is
cut short, run the same line again.

## Leave the whole weave

```bash
rwv leave --all
```

This leaves every repository of every project, and removes rwv's log of
operations and the settings of the lock's merge driver with them. What still
stands afterwards is files: `rwv.toml` and `rwv.lock` in each project repo, and
the workweave directories, which are git worktrees.

A repository that a link leads to in another weave stays that weave's: nothing in
it changes, the output names it with the link, and the exit status is `3`. Run
`rwv leave` in that weave if you want rwv out of it there too.

## Look at what stays

- **A branch `kept-…`** holds commits that were on no branch. Merge it, rename it,
  or delete it with `git branch -D`.
- **A branch in conflict** is on a commit jj had not resolved, where git shows
  directories named `.jjconflict-*`. The output names the last entry of its reflog
  without a conflict; `git branch -f <branch> <entry>` goes back to it, once no
  checkout is on the branch.
- **A `reference` member's files** have no write bits. `chmod -R u+w <member>` puts
  them back, or on Windows `attrib -R <member>\* /S`.
- **Restore points** hold what rwv discarded on your word. `rwv restore-point
  list` lists them, and `rwv restore-point drop <repo> --all` drops a repository's.
- **A directory `rwv-store-given-up`** in `.git` holds files as they were before a
  write that rwv could neither finish nor put back. The output names it where there
  is one. Look through it, then delete it.

## Before you publish with `--mirror`

rwv and jj keep edits you threw away, so that you can have them back: rwv under
`refs/rwv/`, jj under `refs/jj/keep/`. A password you once saved in a file and took
out again can be among them. An ordinary `git push` sends neither, but `git push
--mirror` sends every ref there is. `rwv leave` removes jj's, except where a store
of jj's does not open or was moved aside, which it then says. Restore points stay
until you drop them.

## Come back

To go from the jj build of rwv to the git build, and keep using rwv, see
[Switch back to git](../reference/jj-engine.md#switch-back-to-git).

To go on with jj alone, run `jj git init --colocate` in the repository. It starts a
new `.jj`, whose log begins then.

To go on with rwv, nothing has to be undone. Run rwv in the weave again and it takes
each repository up as it finds it, with the work you did meanwhile. After `rwv leave
--all`, run `rwv doctor --fix` first: it sets the lock's merge driver again.
