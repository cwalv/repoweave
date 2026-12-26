# The jj engine

The **engine** is what rwv reads and writes your repositories with. The standard build uses git. A build with the jj engine uses [jj](https://docs.jj-vcs.dev) (Jujutsu), a version control tool that can work on an ordinary git repository. Your repositories stay git repositories, with the same commits, branches, files and remotes, and you go on using git in them.

The engine belongs to the `rwv` you run. No setting in `rwv.toml` names it, and people on one project can use either. Every release channel installs the git build; the jj build is made from source.

The jj build adds [`rwv undo`](./cli.md#rwv-undo-entry---list---dry-run), which takes back a finished command in every repository at once, and lets you use `jj` in any checkout.

## Switch to jj

1. End every operation in progress, with the `rwv` that began it. `rwv status`, in the weave root and in each workweave, names one where there is one; its `--continue` or `rwv abort` ends it.

2. Build and install it. This needs Rust, takes a few minutes, and installs `rwv` and `rwv-each` into `~/.cargo/bin`:

   ```bash
   cargo install --git https://github.com/cwalv/repoweave --features jj-engine
   ```

3. Check which build runs. In the jj build, `rwv --version` ends in `jj engine)`; the git build names no engine. If the git build answers, another `rwv` comes first on your `PATH`: `type -a rwv` lists them.

4. In a weave an earlier release worked in, run this once, as for any upgrade:

   ```bash
   rwv doctor --migrate
   ```

There is no step per repository. The first command that writes in a repository, such as `rwv workweave create`, takes it up. `rwv status` and a plain `rwv doctor` only read, and take nothing up.

### What that does to a clone

| Added | Where |
|---|---|
| `.jj/`, which `git status` does not show | each checkout, those in workweaves too |
| refs below `refs/jj/keep/`, which keep jj's commits from git's cleanup | the clone |
| the value `refs/jj/keep` of the git settings `log.excludeDecoration` and `transfer.hideRefs` | the clone |
| refs below `refs/rwv/log/`, and the directory `.rwv/log/` in the weave root | what `rwv undo` works from |

Branches, commits, stashes, uncommitted edits and what you have staged stay as they are.

## Switch back to git

1. End every operation in progress with the jj build. The git build cannot: it refuses with `operation-on-other-engine` and changes nothing.

2. Take jj out of the clones, still with the jj build, from the weave root:

   ```bash
   rwv leave --all
   ```

   Everything in the table above goes. A commit that is on no branch, and that only jj lists, gets a branch named `kept-<id>` first. jj's own history of what it did goes for good, and so does the log `rwv undo` works from. [Stop using rwv](../how-to/stop-using-rwv.md) says what else stays and goes.

3. Install the git build, through the channel you had, or with the line above without `--features jj-engine`. If you had it from another channel, `cargo uninstall repoweave` removes the jj build.

4. Set up the merging of `rwv.lock` again, which step 2 took out. Until then most commands refuse with `missing-lock-merge-driver`:

   ```bash
   rwv doctor --fix
   ```

Step 2 can be left out. The git build then leaves each `.jj/` as it is and works beside it, and a jj build run later takes in what happened meanwhile. `rwv leave` in the git build does not remove a `.jj/`.

## What is the same

Commands, flags, exit codes and `rwv.toml` and `rwv.lock` are the same. A sync or a landing that meets a conflict stops the same way, and `git add` and `--continue`, or `rwv abort`, end it. git 2.43 or newer is needed as before. `jj` itself need not be installed.

## What is different

| | git build | jj build |
|---|---|---|
| `rwv undo` | refuses (`no-operation-log`) | takes back the last finished command run in this place; asks which one you mean where a newer one ran in a workweave that is gone |
| A conflict in a file | your text and the incoming one | the text both began from as well, between <code>&#124;&#124;&#124;&#124;&#124;&#124;&#124;</code> and `=======` |
| `git log --all` | your commits | also commits without a message that jj and rwv keep; `git log --branches --remotes` leaves them out |
| A command that a kill cut short | see [Resume or abort](../how-to/resume-or-abort-mid-op-sync.md) | the same; a killed `rwv undo` is finished by the next command that writes |

`rwv undo` does not take back every command: one that makes or removes a whole clone, for example, is only listed. `rwv explain undo` names them. Entries are kept for 30 days.

### Repositories it does not take

The jj build refuses a repository it would read wrongly. `rwv status` shows it as `[unknown]`, says `the jj engine cannot take this repository` with the reason, and exits `3`. These are the reasons:

- a tracked file whose name is not UTF-8;
- a tracked path with a directory named `.jj` in it;
- refs in git's `reftable` format;
- a partial clone made with `--filter=tree:0`; one made with `--filter=blob:none` works;
- the git setting `attr.tree`, or a `core.worktree` that names another directory;
- a file `.git/info/grafts`.

A weave has one engine for all its repositories, so use the git build there, or change what the reason names.

### Windows

A merge that needs a merge driver of your own, a program a `merge` attribute names, is refused on Windows as [`merge-driver-not-run`](./refusals.md#merge-driver-not-run). rwv merges `rwv.lock` itself there, as everywhere.

### Speed

Median time in milliseconds of five runs each, on a Linux virtual machine with 16 cores. Two members had a new commit in each run. The three weaves are **A**, 3 members of 3 files; **B**, 10 members of 3 files; and **C**, 5 members of 3,000 files.

| | A, git | A, jj | B, git | B, jj | C, git | C, jj |
|---|---|---|---|---|---|---|
| `rwv workweave create` | 465 | 2120 | 1164 | 6333 | 1928 | 5436 |
| `rwv workweave delete` | 290 | 1165 | 899 | 2678 | 1226 | 1980 |
| `rwv land` | 872 | 1376 | 1306 | 1619 | 2353 | 2097 |
| `rwv lock --commit` | 187 | 307 | 207 | 375 | 610 | 438 |
| `rwv status` | 101 | 31 | 117 | 70 | 363 | 132 |

Making and deleting a workweave is slower on jj, and `rwv status` is faster. The first `rwv workweave create` after a switch takes longer still, since it takes up every repository.

## Using jj beside rwv

The engine is jj 0.48. The `jj` you run is a program of its own; use 0.45 or newer. `rwv doctor` warns of an older one on your `PATH` ([`outdated-vcs-tool`](./doctor-findings.md#outdated-vcs-tool)).

| You run | What to know |
|---|---|
| `jj commit`, `jj new` | jj moves off your branch, and git then says `HEAD (no branch)`. rwv works on the branch, so it refuses to land and prints the lines that [bring the branch along](../how-to/recover-on-jj.md#rwv-says-alignment-detached). git's hooks, such as `pre-commit`, do not run |
| `jj rebase` | Where it meets a conflict it goes on, and [leaves the commit in conflict](../how-to/recover-on-jj.md#a-commit-is-in-conflict). `rwv land` refuses to land one |
| `jj undo` | It takes back one step in one repository. After a landing that is a part of the landing, so use `rwv undo` instead |
| `jj st` | It counts a conflict as solved once the markers are gone from the file. A stopped rwv operation waits for `git add` as well |
| `jj log` | Every checkout of the repository is in it, those in workweaves too, each with an empty commit of its own. Its name there is jj's (`app1@`), not the workweave's |
| `jj git push` | It first asks for `jj bookmark track main@origin`, once for each branch. `rwv push` does not need it |

Most `jj` commands record every new file that git does not ignore, committed or not, and keep it after you delete it. Read [Before you publish with `--mirror`](../how-to/stop-using-rwv.md#before-you-publish-with---mirror) if a password may have been among them.

## Related

- [When something goes wrong on jj](../how-to/recover-on-jj.md)
- [Stop using rwv](../how-to/stop-using-rwv.md)
- `rwv explain undo`, `rwv explain leave`
