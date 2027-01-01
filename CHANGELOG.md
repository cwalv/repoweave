# Changelog

This changelog starts at 0.23.0. Releases 0.4.0 through 0.22.0 shipped without
entries, and none are reconstructed here — the gap is a gap in the record, not a
claim that nothing changed in them.

## Unreleased

### Upgrade: from 0.28.4 to this release

What a script or a colleague notices, one line each. The entries below say more.

**All who push a project upgrade together.** A lock commit can now record that nobody can say who set a pin, and `rwv push` of an earlier release takes that record for a pin set by name.

**Run `rwv doctor --migrate` once in each weave, from anywhere in it.** It adds what `rwv` last wrote to `.rwv-owned-digests`, in each project folder of the weave and of its workweaves. Until then every command that writes a project refuses there and names that command; nothing is lost by waiting. An earlier release refuses in a weave this one has migrated: to go back to it, delete that file in each of those folders. It is only `rwv`'s own record.

**Once after the upgrade:** type `rwv member pin <member> HEAD --commit` for each member you ever pinned with `rwv member pin` whose pin should follow its checkout again. Earlier releases recorded every such pin alike, so all of them count as set by name now.

**The gita integration is gone.** In a project whose `rwv.toml` has a table `[integrations.gita]`, on or off, each command refuses until `rwv doctor --migrate` has run, which takes the table out in a commit of its own; `rwv status` skips the project, says why and ends with 3. A script that runs `gita` in the weave uses `rwv each` and `rwv status`, or fills gita's list itself with `gita add`.

**The exit status is another.** 3 means that the command did what it could and something is left for you, which the output names with why. A script that goes on only on 0 stops there. By command:

- `rwv activate`: 3 where the project is active and something at the weave's root or in a generated file is left for you to settle:
  - a file, folder or link of yours in a link's place; it was 1, with nothing activated.
  - a lock file that a tool wrote at the root, a tracked file that each weave makes for itself, a change of yours in the part of a file that `rwv` fits to this machine, or a lock file that can't be kept, so that its tool was not run; it was 0.
- `rwv activate <project> --update`: 3, with the project active, where a member that the presented project doesn't share stays or doesn't come. It was 1, with nothing activated, over an edit in the way and a clone that doesn't come, and 0 over the rest.
- `rwv branch create`: 3 where a member stays because its declared branch has an upstream of another name; it was 1, with the new branch made all the same. 3 where a pin isn't in a member's clone in the primary; it was 0.
- `rwv branch delete`: 3 where the branch stays because others land into it or a checkout is on it; it was 1. 3 where `--delete-remote` leaves a branch at a remote because its work hasn't landed there; it was 0. 0 where its work is in its target here and the remote doesn't answer; it was 3, and the branch stayed. 0 over a name that has only a record left, which goes; it was 1.
- `rwv branch set-mode`: 3 where a member stays, for an edit or a commit of its own, with the record written, and where a pin isn't in a member's clone in the primary. It was 0 for both.
- `rwv clone`: 3 where a member could not be cloned; the others and the project stand, and the output names what brings the rest. It was 1. 3 where a `post-checkout` hook fails; it was 1, with nothing left.
- `rwv clone` and `rwv init`: 3 where the project is active and something is left for you to settle, as with `rwv activate`; it was 1 over a file, folder or link of yours in a link's place, and 0 over the rest.
- `rwv doctor --all`: 0 over a clone that no project lists; it was 1.
- `rwv doctor --fix`: 1 while a clone or a link stands in the place of a member's checkout; it was 0, after renaming a clone that held nothing of its own, or taking the link away.
- `rwv land --retire`: 3 where the landing is done and the workweave stays; it was 1, and the operation waited for `rwv land --continue`.
- `rwv lock`, `rwv lock --commit` and `rwv update --remote`: 3 where a pin you set by name stays and its checkout is at another commit; it was 0, and the pin moved.
- `rwv materialize`: 3 where a file, folder or link of yours stands in a link's place; it was 1. 0 over a `Cargo.lock` that you or cargo changed; it was 1, and asked for a flag.
- `rwv member add`: 3 where a `post-checkout` hook fails; the member stands. It was 1, with nothing left. 3 where a tool left its lock file at the weave's root in the place of a link, and the file stays; it was 0, and the file was taken in.
- `rwv member add --role reference`: 3 over a clone in which you have edited a file, and the file stays writable; it was 0, and it became read-only.
- `rwv member pin` and `rwv member set-branch`: 3 where the member stays because its branch has an upstream of another name; the pin is written. It was 0.
- `rwv member place`: 3 where a `git worktree` of the clone isn't there to be told of the move; it was 0.
- `rwv member remove --delete`: 3 where the member is off the list and its clone stays. It was 1 over an edit or an untracked file, with the list untouched, and 0 over an ignored file, which went with the clone.
- `rwv member`, `rwv integration`, `rwv branch set-history`, `rwv workweave set-link`, `set-copy` and `set-disposable`, `rwv update --remote` and `rwv lock --commit`: 3 where a generated file, or `rwv`'s part of a file, stays as it is because you changed it or nobody can say. It was 0.
- The same commands, without `rwv update --remote` and `rwv lock --commit`: 3 where a member's folder is missing, and the generated files stay as they are; it was 0. 3 where somebody sets the same thing otherwise while the command runs, and theirs stays; it was 0.
- The same commands, with `rwv update --remote`: 3 where a file, folder or link of yours stands at the weave's root in a link's place; it stays and the rest is done. They were refused with `surfacing-path-occupied`, which is gone, exit 1.
- `rwv restore-point restore`: 3 where it leaves something as it stands (an ignored file that no path names, a file git is told not to compare, a submodule, a repository in a file's place), with everything else restored and each one named; it was 0.
- `rwv restore-point restore -- <path>`: 1 over a name that neither the restore point nor the repo has; it was 0, and nothing came back.
- `rwv switch`: 3 where a member is on a branch with an upstream of another name; it was 1, with the project and the other members moved all the same. 3 where a pin isn't in a member's clone in the primary; it was 0. 3 where a `post-checkout` hook fails, with everything moved; it was 1, with the rest left where it was. 3 where a submodule stays where it stands and its member moves; it was 1 over an edit in the submodule, with nothing moved, and 0 otherwise.
- `rwv switch` and `rwv pull`: 0 over a changed `Cargo.lock` or another tool's lock file; it was 1, and the output now names the restore point that holds what stood there.
- `rwv sync`, `rwv land` and `rwv pull`: 3 where a dropped member's checkout stays; it was 1. An ignored file, such as `.env`, is enough to keep it now; it was 0, and the file went with the checkout.
- `rwv update` and `rwv pull`, with the other members moved:
  - 3 where a member stays for an edit in the way of its move, where a member's branch has an upstream of another name and where a `post-checkout` hook fails; it was 1.
  - 3 where a member's clone doesn't come; it was 1, with none moved.
  - 3 where a member stays for commits that only it has or for an operation stopped in it; it was 0.
  - 3 where a submodule stays where it stands; it was 1 over an edit in the submodule, with the member held too, and 0 otherwise.
  - 3 where a commit the lock pins doesn't come for a member; it was 0 in the primary, and 1 in a workweave.
- `rwv update --remote`: 3 where a member stays for an edit, a new file or an ignored file in the way of its move; the others moved and the lock is written. It was 1, with no lock written.
- `rwv workweave create`: 3 where a `post-checkout` hook fails; the workweave stands. It was 1, with no workweave. 0 with the name of a workweave whose folder was deleted by hand, which is back then; it was 1.
- `rwv workweave delete`: 3 where a branch stays because others land into it or another checkout is on it, and the rest is gone; it was 1, and nothing was. 3 where a `git bisect` in another checkout goes back to the branch, or another checkout's `HEAD` can't be read, and the branch stays; it was 0, and the branch was deleted. With `--delete-remote` it ends as `rwv branch delete` does.
- In a workweave, `rwv update`, `rwv switch`, `rwv branch create` and `rwv member add`: 3 where a link, a clone or a checkout of another clone stands in the place of a member's checkout; it was 0, after the link was taken away, or a branch made in that clone. `rwv update` and `rwv member add`: 3 where a member stays without its checkout because the clone's record of a deleted one is locked, holds a stopped operation or does not read; it was 1 over a lock, and 0 with the record gone otherwise.

**A flag is gone:**

- `rwv land --continue` takes no `--discard-unlanded`, `--discard-unpublished` or `--discard-unrecognized`. Run the `rwv workweave delete` line that the landing prints, which takes them.
- `rwv materialize` takes no `--adopt-drifted` or `--regenerate-drifted`. Plain `rwv materialize` goes on from a changed `Cargo.lock`; `rwv materialize --regenerate` makes every lock file from nothing.
- `rwv member move` takes no `--continue` or `--abandon-interrupted`. A move is made whole or not at all; one that was killed is ended by the next command that writes.
- `rwv member remove` takes no `--delete-shared-clone` or `--discard-unpublished`. A clone that something holds stays, and the output names what.
- `rwv member set-recurse-submodules` and `rwv member set-url` take no `--no-materialize`. They run no install hook any more; `rwv materialize` runs them.
- `rwv update --remote` takes no `--dirty`. An edit in a member no longer keeps the lock from being written.

**A command refuses, exit 1, where it went on:**

- `rwv abort`, `rwv restore-point restore` and `rwv doctor --fix --set-aside-edited-drift`: over a repository of yours that stands where a file has to go.
- `rwv branch create`: over a member's sparse checkout where a new file of yours stands outside the folders you chose and the branch has one there, or where a submodule out there is at another commit on the branch.
- `rwv doctor --fix --forget-gone-workspace`: over a record locked with `git worktree lock`, one that does not read, and one with commits only a submodule of it has.
- `rwv init --adopt-project-repo`: over a repository without a commit; the output prints the line that makes one.
- `rwv lock`: over an `rwv.lock` that does not parse, and in a project folder that is no repository.
- `rwv lock` and `rwv update --remote`, where the pin would move: over a full clone, a link or another clone's checkout in a member's place, and over a checkout with a stopped operation.
- `rwv lock --commit`: over a member's `branch` changed by hand in `rwv.toml` where you set the member's pin by name and the new branch doesn't have that commit; the `rwv member set-branch` line it prints moves both.
- `rwv member add --new`: where a clone of another remote stands in the new member's place.
- `rwv member move`: over an entry with a change that isn't committed, and where the folder of either project is a link to a repository elsewhere. `rwv member remove` refuses over such a link too.
- `rwv member pin`, `remove`, `move` and `set-recurse-submodules`: in a project repository that has no commit yet.
- `rwv member place`: over a clone that is a link or that git is at work in, one that borrows objects from a relative path, one with a `git worktree` that has a submodule, and one with another repository inside that has a `git worktree`.
- `rwv restore-point restore`: over a file that git is told by hand to leave out of the checkout (`skip-worktree`, with no rule of a sparse checkout saying so), where you name it or the restore point is a set-aside. It was 0, with the file "left" and your edit not back. The refusal has the line that prints your version. A file outside a sparse checkout's part comes back.
- `rwv restore-point restore`: over a path marked by `git add -N`, a submodule where the restore point has a file, an empty folder or one with ignored files where a file comes back, and in a repo without a commit. The other files come back by name, after `--`.
- `rwv update` and `rwv activate --update`: in a project folder that is no repository.
- `rwv workweave create --dir`: over a workweave that lost its marker and lacks a member too.
- `rwv workweave create` on another branch than before: where the clone's record of a deleted checkout in its place holds a stopped operation or does not read.
- `rwv workweave delete`, and `rwv land --retire` before or after it lands: over an edit hidden from git, something that can't be read, a folder you can't list, a clone, a link or another clone's checkout in a member's place, and a clone or submodule whose commits may be the last copy.

**A command refuses before it changes anything, exit 1 as before:**

- `rwv lock --commit`: during a `git bisect` in the project repo. It wrote `rwv.lock` first.
- `rwv switch` and `rwv branch create`: where a new or ignored file is in a member's way. They stopped half-way, with the project on the new branch and that member on the old one.
- `rwv workweave delete`: over a checkout locked with `git worktree lock`. It stopped there, with other checkouts gone. `rwv land --retire` refuses over one, and over a member's folder without its `.git`, before it lands.

**A command goes on where it stopped:**

- `rwv branch set-history`, `rwv integration`, `rwv member` and the other commands that commit a setting: in a project repo on no branch. The output says that no branch leads to the commit.
- `rwv pull --reset-to-upstream` and `rwv update --remote --reset-to-upstream`: over an edit in a file the move doesn't write. The edit stays.
- `rwv switch`, `rwv update`, with `--remote` too, and `rwv pull`: over a new file with the very bytes the move brings.
- `rwv update`, with `--remote` too: a member moves along though a submodule in it has an edit, a new file or a commit of its own. The submodule stays where it is, and the output names it. In a member with `recurse-submodules = false`, a submodule you filled yourself stays as well; the second move refused over it.
- `rwv update --remote`: over an edit in a file the move doesn't write, and over a submodule that stays where it stands. The lock is written, exit 0; it was 1, with the member moved and no lock.
- `rwv workweave create`: into an empty directory.

**Also another:**

- No command but `rwv fetch` brings a tag into a member or the project repo. A script that relied on `rwv pull` for the tags runs `rwv fetch`.
- `rwv doctor` no longer asks for `go`: `rwv` edits `go.work` itself.
- The primary's root has a hidden folder `.rwv-entries`. A command that writes notes there what it is about to do, so that the next one can end it after a kill. It is empty while nothing runs and nothing was cut short. Leave it where it is; `rwv` looks after it.

**What a command says it left:** where `rwv workweave create`, `rwv update` or `rwv switch` can't fill a submodule, it names that once, with git's own reason and the git command that fills it. Where a member isn't where its branch has it, and a file in the way or a branch that takes in from one of another name would keep `rwv update` from it too, `rwv land`, `rwv sync`, `rwv push` and `rwv update --remote` name that, and not `rwv update`. Where a command finds a file of yours in its way and moves it aside, it says where the file lies now and how to compare the two or put it back.

**In `--json`:**

- `rwv abort`, `rwv doctor`, `rwv status`: the `verb` of an operation is never `member-move`.
- `rwv branch delete` and `rwv workweave delete`: `survivors` can carry `dependents`, `checked-out` and `unread`, and each has `site`, `local` or `remote <name>`, as those in `deleted` have.
- `rwv doctor`: new findings are `interrupted-clone`, `stale-branch-record` and `entry-unreadable`, the record of a command that was cut short that this release can't read, with `file`, `id`, `error` and, where there is one, the line `to_end` it. `standalone-in-workweave` has `linked_checkouts` and `link`. `stale-checkout-registration` can have the `sub_kind` `record-held`, with `held_by`, and `workweave-drift` can have `link-in-place`, where it said `missing` or `missing-unfetched`. `unfinished-delete` and `restoring` are gone.
- `rwv fetch`: in `moved_tags`, a tag it deleted is `pruned`, without `to`, and a tag it deleted or moved has `restore_point` where its commit was kept.
- `rwv pull`: `fetched` has no second record for a member whose pinned commit was asked for apart.
- `rwv push`: `tags` lists the tags published with a branch. `reported` has no `pin` `held by no branch` any more.
- `rwv restore-point restore`: no `kept` where nothing was to be written, `mark_again` where a file came back without its `git add -N`, and `left` gives `submodule`, `ignored` and `repository-there` as reasons and `changed-since` no more.
- `rwv status`: `restoring` is gone.
- `rwv sync` and `rwv land`: `prune-refused` has `holds`, `listed_by`, `remove` and, where removing it failed, `failed` in place of `refusal`, `refused` and `message`, and `pruned` has `went`, what went with the checkout and is kept nowhere.
- `rwv update`: a member that couldn't come along is `failed` with the reason, or in `judged`; the envelope comes also where a clone failed, with the others' results.
- `rwv update --remote`: `left_pins` lists the pins you set by name that stayed, and a member it left where it stands has the `kind` `failed`, with exit 3 and the others' lock written.
- `rwv workweave create`: `placements` has one record for each member and none for a submodule.
- `rwv workweave delete`: `left` has a line for each thing that came or changed meanwhile and stays.

### Added: `rwv doctor --end-where-it-stands <id>` ends a cut-short run that goes neither on nor back

A command that was killed in the middle is finished or taken back by the next command that
writes. Where it could do neither, because something the run was to change stands at a third
value, or because the record of the run can't be read, every command that writes refused and
nothing led out. Now the refusal prints the line `rwv doctor --end-where-it-stands <id>`, and
that line ends the run with everything where it stands. It names each thing it left, what git
still has locked, what was moved aside, what never ran and where the run's text is kept, with
exit 3. Where not even the start of the record can be read, it says that nobody can tell what
the run was at; every command that writes in the weave stops until the line is run.

### Changed: `rwv member set-role` writes all of its change or none

The role, `rwv`'s part of `Cargo.toml` and the like, the write bits of the member's files and
the commit were written one after another, and a kill or a failure in between left some of
them done and the rest not; "its files could not be settled" could stand beside a commit. Now
the role, the generated files and the write bits go together and the commit follows, or no
file is touched. If it's killed in the middle, the next `rwv` command that writes there
finishes it and says so; one that only reads tells you. If it's killed later, while an
install hook runs or before the commit, the next `rwv` command names the line that makes the
commit, which is the same command again.

A role you typed into `rwv.toml` and didn't commit gives way to the one you name, and the
output says so. A role that stands already still settles the member's files and makes the
generated files anew; it no longer says how many files it settled. A file you edit in the
member while an install hook runs stays writable and is named; the commit is made. If somebody
sets the role to something else meanwhile, theirs stays and nothing is committed, exit 3.

### Changed: a new role starts `cargo` only where it changes what `cargo` reads

`rwv member set-role` ran `cargo fetch` for every role, also from `owned` to `dependency`,
which changes nothing for `cargo`. Now it doesn't, and nor do `rwv member remove`, `move` and
the `rwv integration` commands, where the change leaves all that `cargo` reads as it is and
the commit has `Cargo.lock` as it stands. If your `Cargo.lock` was out of date before, such a
command no longer brings it up to date by the way: `rwv doctor` names it, and `rwv
materialize` does it.

### Changed: `rwv member set-recurse-submodules` writes all of its change or none

The setting, `rwv`'s part of `Cargo.toml` and the like, and the end of tracking for what
each weave generates for itself went in with two commits, and a kill or a hook that refused
left the files changed with nothing committed. Now it is one commit, and where that can't be
made no file is touched. If it's killed in the middle, the next `rwv` command that writes
there finishes it and says so; one that only reads tells you.

It runs no install hook, so it no longer waits for `cargo`, `npm` or `uv`. A lock file that
is now older than the part beside it is named, and so is one that a tool left at the root
where a link belongs: it stays, exit 3, and `rwv materialize` takes it in. A value you typed
into `rwv.toml` and didn't commit gives way to the one you name, and the output says so; it
was silent before. A file that each weave generates for itself and that was committed or
marked for commit with settings of yours in it stays tracked and is named, exit 3; it was
untracked, and what you had marked was gone. A weave-root link whose place lies behind a
link of yours, such as one from `.claude` to your dotfiles, is named and left, exit 3; it was
made in the folder your link leads to, where it led nowhere. In a project repo on no branch
the change is committed there, and the output says that no branch leads to that commit; it
was refused. A project repo without a first commit is refused, where it went on before.

As before, every file keeps the line endings you gave it, whatever `core.autocrlf` says. But
where git would write other ones and a hook of yours changes the same file as the commit is
made, the command now refuses and writes nothing; it went through before.

### Changed: `rwv branch create` makes the branch everywhere or nowhere

The project's branch, its record and each member's branch were made one after another, and a
kill or a failure in between left the project on the new branch with members on the old one,
or a branch without a record. Now they come together or not at all. If it's killed in the
middle, the next `rwv` command that writes there finishes it or takes it back, and says so.

In a workweave, a commit that `rwv.lock` pins and no clone here has is fetched first, and
where nobody gives it, nothing is made; the branch stood there before the error came. A
project that the weave doesn't present, and that shares a member with the one it does, is
refused before anything is made too.

### Changed: `rwv switch` moves the project and every member together or not at all

The project repo went to the branch first and each member after it, so a kill or a failure in
between left the project on the new branch with members on the old one. Now they come together
or not at all, `--detach` too. If it's killed in the middle, the next `rwv` command that writes
there finishes it or takes it back, and says so. "switched to" is printed once everything has
moved.

A switch that changes very many files takes longer for it: 1.4 to 1.6 times as long with
20,000 changed files in one repo, and nearly twice as long with 2,000 in each of ten. With 2,000
in one repo alone it takes as long as before. What you get for that: each file is noted and
laid aside before it changes, so after a kill every one of them goes on or back, and none is lost
in between.

With many members of which few files change it's quicker: they are looked at and moved side by
side, up to eight at a time. With 30 that all move, `rwv switch`, `rwv update`, `rwv branch
create` and `rwv branch set-mode` take between half and three quarters of the time they took.

In a workweave, a commit that `rwv.lock` pins and no clone here has is fetched before anything
moves, and where nobody gives it, the switch refuses; the project had moved by then. The switch
also refuses before anything moves, where the project had moved already, over a member that the
project the weave presents lists too, and over one that would have to go to a branch that takes
in from a branch of another name.

`rwv branch create --at` onto a commit where a member is a `reference`, or no longer one, left
the write permissions of that member's files as they were. They follow the role now. A file with
an edit of yours stays writable where its member becomes a `reference`; `rwv switch` made it
read-only.

### Changed: `rwv update` moves every member that can go, together

Each member was moved by itself, so a kill left some of them moved and one perhaps
half-way. Now `rwv update`, `rwv pull` and `rwv activate --update` move the members
together or not at all. If it's killed in the middle, the next `rwv` command that writes
there finishes it or takes it back, and says so. A missing clone comes before that, each
by itself, so those that came stay, and one cut short leaves nothing in its place.

What keeps one member no longer keeps the others. A clone its remote doesn't give ended
the run with nothing moved; now that member is named and the rest move. With any member
left the exit status is 3, and the output has the line that takes it along later.

- An edit that the move doesn't touch goes along. Any edit held a member that had to
  change its branch, and what you had marked for the next commit in a checkout that was
  deleted by hand stayed off its branch.
- In a workweave, a member without a pin gets its checkout, at the tip of its declared
  branch as last fetched. `rwv update` said it was done and made none.
- In a workweave made with `--branch`, a missing checkout comes straight onto that
  branch. It was made on a branch named after the workweave first, which stayed behind.
- With no project active, `rwv update --project <name>` activates the weave's only
  project too, as plain `rwv update` does. So a clone that was cut short goes on.
- `--json` gives a member that couldn't come along as `failed` with the reason, or in
  `judged`; the envelope comes also where a clone failed, with the others' results.

### Changed: `rwv branch set-history`, `rwv workweave set-link`, `set-copy`, `set-disposable` and `set-default-create-basedir` write all of their change or none

The first four wrote `rwv.toml`, the files `rwv` writes beside it and the end of tracking
for what each weave generates for itself, and then made up to two commits; a kill left the
files changed with nothing committed. They go as `rwv member set-recurse-submodules` does
now: one commit, or no file is touched, a kill in the middle is finished by the next `rwv`
command that writes there, and a link of yours at the weave root, a change of yours inside
`rwv`'s part of a file or a file each weave generates for itself with settings of yours in
it is named and stays, exit 3. The output says what it said. A file that `rwv` writes beside `rwv.toml` and that no commit has yet, such as `<project>.code-workspace`, goes into the same commit.

They no longer ask which branch the project repo is on or whether its branch has a record:
in a project repo on no branch, or on a branch no record names, the change is committed
there, and the output says that no branch leads to that commit; they were refused. A value
you typed into `rwv.toml` and didn't commit gives way to the one you name, and the output
says so; it was silent before.

`rwv workweave set-default-create-basedir` writes the workweave index in one step, and a kill
in the middle leaves the old index or the new one. A `rwv workweave create` recording at the
same moment still waits for it, and its entry is not lost.

### Changed: `rwv member remove` writes all of its change or none

The entry in `rwv.toml`, the pin in `rwv.lock`, `rwv`'s part of `Cargo.toml` and the like and
the commit were written one after another. A kill in between, or a commit hook that refused,
left the files changed with nothing committed. Now the files go together and the commit
follows, or no file is touched. If it's killed in the middle, the next `rwv` command that
writes there finishes it and says so; one that only reads tells you. If it's killed later,
while an install hook runs or before the commit, the next `rwv` command names the line that
makes the commit, which is the same command again. With `--delete` in that line it deletes the
clone then too. If a commit hook refuses after an install hook has run, the files stay changed
and the output names that same line.

- Where nobody had committed an `rwv.lock`, a removal no longer commits an empty one.
- An `rwv.toml` or `rwv.lock` that you marked for commit and that does not parse stays marked
  and is named, exit 3. It went into a restore point, and the new text was marked in its place.
- If somebody puts the member back into `rwv.toml` while an install hook runs, it stays on the
  list, nothing is committed, and `--delete` leaves the clone, exit 3.
- A project repo without a first commit is refused. In one on no branch the change is
  committed there, and the output says that no branch leads to that commit.
- Where the project's folder is a link to a repository elsewhere, the command is refused and
  nothing changes. Run it in the weave that has the repository.

### Fixed: `rwv member remove --delete` keeps what you made in the clone while it ran

`--delete` looks at the clone before it writes, and once more before it deletes. The second
look passed over what `git status` doesn't show: an ignored file such as `.env`, an edit under
`skip-worktree`, a hook, a setting, a tag, a commit that only the reflog names. Made between
the two looks, such a thing went with the clone, exit 0. Now the clone stays, the output says
that it changed after it was judged, exit 3.

### Changed: `rwv member move` changes both projects or neither

The destination's commit came first and the source's after it, so a hook that refused in the
source, or a kill, left the member in both. Now both commits are made or neither, and a hook that
refuses in either project leaves nothing written. A move that is killed is ended by the next `rwv`
command that writes there. If it's killed while an install hook runs, the next `rwv` command names
the line that makes both commits, which is the same command again.

- `rwv member move --continue` and `--abandon-interrupted` are gone, and `rwv abort` has nothing to
  put back. The operation's `verb` in the `--json` of `rwv status`, `rwv abort` and `rwv doctor` is
  never `member-move`.
- A move that 0.28.4 or an earlier release left stopped is refused with the ways to end it: that
  release finishes or aborts it, or `rwv abort --discard-unreadable-record` ends it here. That moves
  nothing back, and says for each project whether it lists the member.
- If the member's entry in the source's `rwv.toml` has a change that isn't committed, the move is
  refused as `member-entry-uncommitted`. The committed entry went over, and the change was lost.
- A `post-commit` hook of either project runs once both are written. One that fails is named with
  the line that runs it again, and the exit status stays 0; it was said nowhere.
- Where the folder of either project is a link to a repository elsewhere, or its repository has no
  commit yet, the command is refused and nothing changes.

### Changed: `rwv lock` writes all of its change or none

`rwv lock --commit` wrote `rwv.lock`, settled what a hand edit of `rwv.toml` asked for, and
committed last. A hook that refused, or a kill in between, left the new lock in the file, and
sometimes a branch switched or a pin moved, with nothing committed. Now the lock, the commit
and all that goes with it are there together or not at all: after a refusing hook `rwv.lock`
is as it was. If it's killed in the middle, the next `rwv` command that writes finishes it or
takes it back, and says so.

If you change a member's `branch` in `rwv.toml` by hand, plain `rwv lock` too takes the member
there and pins it at the branch's tip; it refused and named `rwv update`. A pin you set by name
stays where the new branch has its commit, exit 3; where it hasn't, `rwv lock` refuses and prints
the `rwv member set-branch` line that moves both. It used to move such a pin with the branch and
say nothing.

### Changed: `rwv member pin`, `rwv member set-branch` and `rwv branch set-mode` do all of their work or none

`rwv member pin --commit` and `rwv member set-branch` wrote the files, moved the member and
committed last, so a commit hook that said no left the lock changed, or the member on its new
branch, with nothing committed. Now after such a hook everything is as it was. A
`rwv member set-branch` with an install hook to run writes the files first, runs it and then
commits; where that commit is refused, the output has the line that makes it.

The member branches that `rwv branch create` and `rwv workweave create` set with `--set-branch`
and `--set-new-branch` go the same way, once the new branch is there: all of them or none.

`rwv branch set-mode` wrote the record and moved the members afterwards, and a kill in between
left them where the old record had them, which nothing named. Now the record and the members go
together. If any of the three is killed in the middle, the next `rwv` command that writes there
finishes it or takes it back, and says so.

A project folder that is no repository is refused by plain `rwv lock` too, as by the commands
that commit: rwv keeps what it is about to do in the project's store. Type `git init` in that
folder and commit `rwv.toml` once; `rwv init` and `rwv clone` always make one.

`rwv lock` no longer writes into the project's `rwv-records` branch what was fetched for it.
It reads the two together, and the next command that writes a record puts them into one.

### Changed: `rwv member split-branch` splits every member you name or none

Where a commit hook said no, `rwv member split-branch` had already put the first member on
its new branch and edited `rwv.toml` and `rwv.lock`; the shared branch never went back, and
the same line then refused. Now nothing has changed, and the same line works once the hook is
content. The same holds where an edit, or a new branch that takes in from one of another name,
is in the way: no branch is left behind. Several members named in one line go in one commit,
which names each; it was one commit for each.

### Fixed: `rwv update` sees the `rwv.toml` that another checkout committed

When git moved the project's branch from another checkout, `rwv update` went by the `rwv.toml` that still stood in the folder and said it was done, and
a member the move had added was never made. Now it takes the project's files along first, as
`rwv switch` and `rwv pull` do.

### Changed: `rwv restore-point restore` writes all of it or nothing

The restore point of what stood, the files, what is staged and, with `--whole`, the move of
`HEAD` come in one change now. A restore that was killed in the middle had to be typed again,
and until then every other command stopped there. The next command that writes there ends it
now, and says so. A filter that failed, such as Git LFS without its server, left some files
restored and some not; now nothing is written.

- A file you save while the restore runs was left as it is and named. The restore reads it
  again now, so your text is in the restore point and the file comes back. If something
  writes there each time, nothing is written, and the line to type again is printed.
- An ignored file in a folder that stood where a file comes back was deleted, and no restore
  point had it. The restore is refused now and names the folder.
- An ignored file that stood where a file comes back was written over, and no restore point
  had it. It is in the restore point now.
- A file with an edit that git was told not to look at (`git update-index --assume-unchanged`)
  was left as it was and named. It comes back now, and your edit is in the restore point.
- Where nothing differs, no restore point is made; there was one each time.
- `--whole` does what `git switch --detach` does: a file committed since the restore point goes,
  unless you edited it, where it stayed behind as a new file; and git's `post-checkout` hook runs.
- A submodule comes back with what was staged for it, if it has no edits, and is named where only
  its own `HEAD` differs.
- `--whole` brings a file that you had marked with `git add -N` back without the mark, and prints
  the line that marks it again.
- Restores are quicker, by about a third where few files change.

**If an earlier release was killed in a restore**, `rwv status` names it, and
`rwv doctor --fix --abandon-interrupted` ends it: the files stay as they are and are kept in a
restore point. Then type the restore again.

### Changed: `rwv member set-url` writes all of its change or none

Where a commit hook said no, `rwv.toml` and `rwv.lock` stood edited and uncommitted, and the
member's branch took in from the new remote already. Now nothing has changed then, and a
`set-url` that is killed is ended by the next `rwv` command that writes there.

- A url that names the same place in another spelling is written and committed, `https://` for
  `git@` say. It was "already has that url; nothing to change", and `rwv.toml` kept the old one.
  The clone's remote keeps its url, and the output has the `git` line that changes it there. It
  says so for the project's own url too.
- A url you typed into `rwv.toml` by hand is committed when you set the same one, and the branch
  is relinked. It stayed uncommitted.
- An `rwv.toml` marked for commit that does not parse stays marked and is named, exit 3, as with
  the other commands that change a setting. It went into a restore point.
- No install hook runs, and `--no-materialize` is gone: no file that `rwv` or a tool makes depends
  on a member's url.
- A user name or password in the url is printed as `***`, in the commit's message too, and so it
  is where another command reports the changed url and where a remote's name is taken. It was
  printed whole. In `rwv.toml` and `rwv.lock` it stands as you typed it, and they are committed.

### Changed: `rwv member place` moves the clone and its entry together or not at all

The clone moved first, and `rwv.toml`, `rwv.lock` and the commit came after it. A commit hook that
refused, or a kill, left the clone at its new path and the change uncommitted. Now a hook that
refuses leaves everything where it was, and a place that is killed is ended by the next `rwv`
command that writes there. If it's killed while an install hook runs, the next `rwv` command names
the line that makes the commit, which is the same command again.

- A clone that is a link, one that borrows objects from a path written relative to it, and one with
  a `git worktree` that has a submodule are refused before anything changes, for they would not work
  after the move. They were moved. Move such a clone yourself, and the same line changes the entry.
  So is a clone with another repository inside that has a `git worktree`, borrows objects so, or
  has its store elsewhere. Any other repository inside goes along, as it did.
- A clone with a `*.lock` file of git's in it is refused too: git is at work there, or was cut
  short.
- The commit says `member place <path>`; it said `member move <path>`.
- The folders above the old path stay, empty as they may be.
- In a project repo on no branch the change is committed there, and the output says that no branch
  leads to that commit; it was refused.

### Changed: `rwv member add` adds all of a member or nothing

The clone, a workweave's checkout, the entry in `rwv.toml`, the first pin and the files
that follow from it now come in one step and one commit. If `rwv` is killed meanwhile,
the next `rwv` command that writes there finishes it and says so. What else is different:

- `Ctrl-C` while it clones leaves nothing in the member's place. It left part of a clone
  there, and the same command then refused. What is left in a hidden folder beside it, `rwv
  doctor` names.
- What a killed or stopped run had written and not committed, the same command commits.
  It left it uncommitted.
- In a workweave, an add that is refused leaves no checkout behind. It leaves the clone
  it fetched, as before, and names it.
- In a workweave made with `--branch` or `--new-branch`, an owned or fork member comes onto
  that branch, as with `rwv workweave create`, or onto none where that is a declared branch. It
  came onto a branch named after the workweave.
- `--new` refuses over a clone of another remote in the new member's place, as `<url>`
  does. It took that clone for the new one.
- A `post-checkout` hook of yours runs once the member is added, before any tool. One that
  fails is named with the line that runs it again, and the exit status is 3. It took the
  clone away, and nothing was added.
- `--role reference` leaves a file you had edited in the clone writable, names it and
  ends with 3. It made the file read-only and said nothing.
- A lock file that a tool left at the weave root where a link belongs stays there and is named,
  exit 3, as with the other commands that change a setting; `rwv materialize` takes it in. The
  add took it in by the way.
- Where a file such as `Cargo.toml` has rwv's part in it, isn't committed, and rwv has no notes
  of what it last wrote there, the add leaves that file as it is, names it and ends with 3, as
  the other commands do; the new part is in the commit. It wrote over the part.
- A clone with a stopped rebase that is taken with `--role reference` keeps its files writable,
  is named, and ends with 3. They became read-only.
- A user name or password in the URL is printed as `***`. It was printed whole. In
  `rwv.toml` it stands as you typed it.
- A member that is listed already is told as `Repository already exists in manifest at
  '<path>'`, and no longer with `; re-running its activation`.

### Fixed: a `git worktree` of a clone works on after `rwv member place`

`rwv member place` moved the clone and left every `git worktree` of it behind: git said `fatal: not
a git repository` in each, whether it stood inside the clone or elsewhere. Now each is led to the
new path, and what was edited in it is as it was. One whose folder isn't there is named, exit 3.

### Changed: `rwv activate` and `rwv materialize` write all of their change or none

`rwv activate` took the links away, made the new ones, ran the tools and wrote
`.rwv-active` last. Killed in between, it left a weave root with the links of one
project and the name of another. `rwv materialize` took the files of a turned-off
integration away one by one, and could make two commits.

Now each writes its links, files and commit as one change, and the tools run after
it. Killed anywhere, the weave root shows the old project or the new one, and the
next command ends what was cut short.

`rwv activate` exits 3 where the project is active and something is left for you to
settle, and names what settles it:

- a file, folder or link of yours stands in a link's place: move it;
- a tool wrote its lock file at the weave's root: `rwv materialize` takes it in. The
  message named `rwv doctor --fix`, which does it too;
- the project tracks a file that each weave makes for itself: `rwv materialize` takes
  it out of the commits, and the file stays;
- you changed `rwv`'s part of a file: take the change out of that part.

A script that goes on after `rwv activate` only where it exits 0 stops there.

- A setting in `rwv.toml` that does not read, or two integrations that rule each
  other out, stop `rwv activate` before it changes anything. It moved the links and
  then failed.
- `rwv materialize` over a file with an edit of yours takes `rwv`'s part out of the
  commit too, and leaves the edit uncommitted. It left the whole file for your commit.

### Changed: `rwv integration` makes one commit, after its tools have run

`rwv integration set-enabled`, `swap` and `set` wrote `rwv.toml` and the generated files,
ran `cargo`, `npm`, `pnpm` or `uv`, and committed in up to two commits. A kill on the way
left the files changed and nothing said so. Now there is one commit, with the lock file
the tool made in it. If the command is killed before that, the next `rwv` command there
says so and names the line to run, which is the same command again. Your own uncommitted
edits stay out of the commit either way.

- A tool that fails is named with what the commit has: "the commit has the old
  Cargo.lock", or no such file. The exit status stays 0. Where it said `(exit status: 101)`
  it says `: cargo ended with exit status: 101`.
- A `pnpm-lock.yaml` that `pnpm` changed goes into the commit, as the other tools' lock
  files did. It was left uncommitted unless it was new.
- A lock file you had changed stays out of the commit as before, and the output now has
  the two lines that commit it.
- The very key set to something else while a tool runs stays as it was set, nothing is
  committed, and the exit status is 3. It was committed over, exit 0.
- A manifest that changes while a tool reads it keeps the lock file out of the commit and
  is named, exit 3, with the setting committed. The command was refused, exit 1.
- A file that `static-files` newly lists and that is committed already keeps your
  uncommitted edit of it out of the commit. The edit went in.
- Two rivals turned on by hand, or a table of any integration that doesn't read, refuse
  before anything is written.
- A value of the key that you typed and didn't commit gives way to the one you name, and
  the output says so. In a project repo on no branch the change is committed there, and
  the output says that no branch leads to that commit.

### Changed: `rwv init` makes a project whole or not at all

`rwv init` wrote its files into `projects/<name>/` one after another, and a commit hook that
refused, or a kill in the middle, left a project without its commit there. The same line was
then refused, for the folder stood. Now the project is made in a hidden folder beside its
place and moved there once it is whole. Where something fails or a hook refuses, nothing of
it is left, and the same line makes it. A kill leaves the hidden folder, which `rwv doctor`
names then. A commit hook of
yours runs in that folder, so one that prints or checks its path sees another than
`projects/<name>/`.

### Added: `rwv doctor` names what a clone that was cut short left

`rwv clone`, `rwv member add`, `rwv update` and `rwv init` fill a hidden folder,
`.rwv-brought-…`, before anything stands in its place. Where a kill or Ctrl-C leaves something
in one, `rwv doctor` names it as `interrupted-clone`, with its size and the line that removes
it. `rwv doctor --fix` leaves it, and the folder of a clone that still runs isn't named. An
empty one goes with the next command that clones.

### Changed: `rwv clone` puts the project and each member in its place whole or not at all

`rwv clone` cloned each repo straight into its place. Ctrl-C or a kill in the middle left part
of a clone there, which every later command took for the whole one. Now each is brought to a
hidden folder first and moved once it is whole, the project before its members and each member
as it has come. A clone that is cut short keeps those, and `rwv update --project <name>`
brings the rest. A kill, or Ctrl-C while a submodule comes, leaves the hidden folder, which `rwv
doctor` names then.

A member that could not be cloned, whatever its role, made the clone end with exit 1 and no
way on. Now it is named with why, everything else stands, and the output ends with two lines:
`rwv update --project <name>` clones it once it can be reached, and `rwv activate <name>` works
without it. The project isn't activated until then, as before, and the exit status is 3. In
`--json` the member's outcome is `failed`, as it was.

A clone that is refused, that fails to get the project, or whose first commit with
`--init-manifest` a hook refuses, leaves nothing on disk, the folder it made included. A
password in an address is no longer printed. A `post-checkout` hook of yours, from a git
template or `core.hooksPath`, runs once the project or the member stands in its place. One that
fails no longer takes the clone away: it is named with the line that runs it again, all else is
done, and the exit status is 3. So it is where `rwv update` clones a member.

### Fixed: `rwv init --adopt-project-repo` commits none of your own uncommitted lines

It commits `rwv`'s line in `.gitattributes` and its part of `<name>.code-workspace`, and lines
of your own there that you had not committed went into the same commit. Now the commit takes
`rwv`'s part alone, and yours stay staged or unstaged as they were; the output names what is
still uncommitted. The files, the commit, the branch's record and the lock's merge driver are
written together or not at all, so a commit hook that refuses leaves the repository as it was;
it left the files behind. An `rwv.lock` that stands there with changes no commit has is kept as
a restore point before the first lock takes its place, and the output says how to bring it
back; it was lost. A repository without a commit is refused, where it went on before.
The refusal prints the line that makes one, which works in an empty repository too, and the
same line now stands wherever `rwv` refuses a project repo for having no commit.

### Changed: a `post-commit` hook of the project repo runs once a setting is written whole

`rwv branch set-history`, `rwv integration`, `rwv member set-recurse-submodules` and `rwv
workweave set-link`, `set-copy` and `set-disposable` ran it as they made their commit, and
said nothing where it failed. Now it runs once, after everything the command writes is
written. One that fails is named with the line that runs it again, and the exit status stays
0. If the command is killed before the hook has ended, the next `rwv` command there names it
and doesn't run it.

### Fixed: a command that waits for another's claim no longer slows it down

A command waiting for a claim another holds wrote and flushed a claim file of its own at
every poll, and only then found that one stood; with three commands at once in one weave
that was up to some 900 ms of flushing a run, and it slowed the one waited for. Now it looks
first, and writes only where no claim stands.

### Fixed: a submodule whose `post-checkout` hook fails stays checked out

Where `rwv` checks out a submodule in a workweave from what the clone has, a `post-checkout`
hook in it that failed took the submodule away again, and it was called uninitialized. Now
it stays, as after `git submodule update`, those in it are checked out too, and the hook is
named with the line that runs it again. The exit status is as before.

### Removed: the gita integration

`rwv` no longer writes `gita/repos.csv` and `gita/groups.csv`. `rwv each` runs a command
in every repo of the project and `rwv status` shows where each one stands. gita itself
goes on working by hand: `gita add` puts repos on its list.

A project with a table `[integrations.gita]` in its `rwv.toml`, on or off, is refused, and
the refusal names `rwv doctor --migrate`. That takes the table out, and commits only
that. It also takes away the links `gita/repos.csv` and `gita/groups.csv` at the root of
the weave and of each workweave, and the project's `gita/repos.csv` where it is as `rwv`
wrote it. One you changed stays, and so does `gita/groups.csv`, which is committed and
from now on yours.

### Fixed: on Windows, `rwv workweave delete` no longer refuses a workweave over what rwv linked itself

In a project named with a slash, such as `team/app`, `rwv workweave delete` refused on Windows and said the workweave held `.cargo` and `.tool`, which nothing declares disposable. They held only links rwv had made. It now takes the workweave away, as it does elsewhere.

### Fixed: a landing or a sync over a link that becomes a folder no longer names a file behind the link

When a member tracks a symlink to a folder and the move puts a folder of that name there, `rwv land` and `rwv sync` go on: the link goes, and the file the same name would have had behind it is not in the way, tracked or not. Where a link of yours that git doesn't track stands in the way, the refusal names the link, not a file behind it, so that removing what it names takes only the link.

### Fixed: `rwv push` over many unpublished project commits no longer sits silent for minutes

With thousands of project commits its remote didn't have, `rwv push` (and `--dry-run`) started a dozen git processes and more for each of them, twice, and said nothing meanwhile: for one project of 3900 such commits that was over ten minutes on a busy machine, and is a few seconds now. The commits' `rwv.toml` and `rwv.lock` are read together, once; what refuses a push is the same. `rwv push` says at the start, on stderr, how many commits of the project it is looking at, and which remotes it asks what they have. `rwv update --remote` reads the same commits the same way.

### Fixed: `rwv push` shows what a pre-push hook and the remote print when the push goes through

A `pre-push` hook's words, and the lines a remote sends back (`remote: ...`), were shown only when the push failed; a push that went through showed none, though plain `git push` does. They now reach stderr once the push has gone through, for each repo, under its `[<repo>]` prefix where pushes run side by side, and with `--json` as well. A push that fails says what it said before, once.

### Changed: `rwv push` no longer names older project commits whose lock points at a commit no branch holds

`rwv push` used to list, under `pin` `held by no branch`, each commit that an older project commit of the range pins and that no branch reaches, with the choice to publish it under a branch name. That notice is gone, from the text and from `--json`'s `reported`. What the pushed lock itself points at is still made sure of: the project branch is withheld until every pin it holds is reached. An older commit's pin that no remote has shows only when somebody checks that commit out elsewhere; a branch pushed under any name holds it.

### Fixed: `rwv lock` and `rwv status` work from inside a project named with a slash

In a project named `team/app`, run from its folder or from one below it, `rwv lock` refused: it took the project to be `team`, which does not exist, and told you to pass `--project team`. `rwv status` warned the same. The project is now the folder at or above where you stand that holds an `rwv.toml`, so `team/app` and `team/lib` side by side are told apart. A folder under `projects/` with no `rwv.toml` is no project, and gives no hint.

### Changed: `rwv workweave create` makes a whole workweave or none

A create that one member refused took itself back by hand, and could leave a directory,
branches or restore points behind. Now the checkouts, their branches, the record, the
marker and the index entry are made together or not at all. All members whose branch name is
taken are looked at before anything is written.

- Killed in the middle, a create left a directory that you had to clear yourself. Now the
  next `rwv` command that writes ends it and names the `rwv workweave create` line that does
  the rest, such as copies and generated files. A file you put where a copy goes meanwhile
  stays, and is named.
- A `post-checkout` hook runs once all checkouts stand. One that fails no longer takes the
  workweave away: it is named with the line that runs it again, and the exit status is 3.
  With `--hook-mode` and `--claude-hook` it is 0, as after an install hook that fails.
- A new workweave no longer begins with a commit of `rwv`'s own that untracks a file each
  workspace makes for itself, `.cargo/config.toml` say. The file stays as it is committed,
  and one line names it with the `git rm --cached` that takes it out.
- A member that isn't on the feature's branch is always on none, at its pin. It was put on
  its declared branch where the workspace you made the workweave from had another one
  checked out.
- An empty directory is taken. `--dir` over a workweave that lost its marker gives it a new
  one only where every member stands.
- A command that waits for another one that is changing the project's workweaves says so
  after a moment, and who holds it up.
- Where a create of an earlier release was cut short before it recorded where the new branch
  lands, the same line typed again no longer writes that record: `rwv land` refuses there, and
  `rwv doctor --migrate`, which it names, writes it.

### Changed: a workweave of a sparse clone has the folders you chose, as with `git worktree add`

Of a clone made sparse with `git sparse-checkout`, `rwv workweave create` wrote every file
into the new checkout. Git's list of the folders you chose was copied into it, but nothing
went by it. Now the checkout has those folders and no others. To have one more there, run
`git sparse-checkout add <folder>` in it; `git sparse-checkout disable` brings everything.

**In a workweave you already have, files will go.** One that an earlier release made of a
sparse clone still has every file. The first command that brings such a member to another
commit takes the files outside your folders away, as `git switch` does there. Only files that
are as they were committed go: one you edited stays, or the command refuses and names it
where the other commit has it changed, and a new file of yours stays too. To keep them all,
run `git sparse-checkout disable` in that checkout first; run later, it brings them back.

### Changed: what a partial clone lacks is fetched in one go, before anything is written

A clone made with `git clone --filter=blob:none` has the contents of a file only once git
needed them. `rwv workweave create` left it to git to fetch them as it wrote the files, one
connection for each file: 505 files took 9 seconds with the server on the same disk, and now
take 0.2.

Now `rwv` looks beforehand which contents are missing, says how many it fetches and for
which repo, and fetches them at once. It keeps no other command waiting meanwhile, and
writes only when all of them are there. Where they don't come, nothing is written in that
repo, and the output has what git said and the command that fetches them.

`rwv` fetches them from the one remote that the clone is set to get them from
(`remote.<name>.promisor`); where two are set, it names both and leaves the repo as it is. A
clone made with `--filter=tree:0` can lack folders too: those `rwv` doesn't fetch, and the
output has the git command that does.

### Changed: `rwv workweave create` under its old name brings a deleted workweave back

After you deleted a workweave's folder by hand, `rwv workweave create` under the same
name refused, and the line it printed refused too. Now it brings the workweave back where
it stood: each checkout on the commit and branch it was on, with its staged files. Doctor's
`workweave-directory-gone` finding prints that line. What was not staged went with the
folder.

### Changed: what you put in the place of a member's checkout stays

A link at a member's place in a workweave was taken away by `rwv doctor --fix` and `rwv
update`, and where it led to something, `rwv member add` took that for the checkout and set
the write bits of its files. Over a checkout that is linked to another clone, or a clone,
`rwv update`, `rwv switch` and `rwv branch create` made a branch in that clone and moved what
stands there onto it. Now all of these leave it as it is, write nothing behind it, name it with
what to do, and go on with the other members. `rwv sync`, `rwv land` and `rwv pull` refuse
over one they would have to move, and say what stands there; they sent you to `rwv update`
before, which did not help. Move it out of the workweave, and `rwv update` makes the
checkout. The same holds where a folder above the members is a link into the primary or another
workspace: `rwv update` and `rwv switch` put the primary's own checkout on the workweave's
branch there. A folder linked to a disk no workspace has is used as before.

### Fixed: `rwv member add` and `rwv clone` leave what isn't theirs

Where a link at a member's place leads into another weave, `rwv member add` took the
clone there as this weave's member, set the write bits of its files and made checkouts of
it. It refuses now and names the link. A link to a clone no weave has is used as before,
and `rwv member add --adopt` takes one by the link's path, which it refused. When `rwv
clone` or `rwv member add --new` fails and takes back the repo it made, a file that
something else put into it meanwhile stays, with the repo, and is named; it was deleted.

### Fixed: a new workweave starts with what git tracks as it was committed

`rwv workweave create` copied a `Cargo.lock` you had changed and not committed over the
committed one in the new workweave, so that began with an edit nobody made in it, while
the output said that your changes stay where they are. A file of a member named in
`[workweave]` `copy` went the same way where git tracks it. Now a tracked file is as its
commit has it, your change stays in the workspace you made the workweave from and is
named there, and a file no commit has comes along as before. And where a create fails
and takes itself back, it leaves a file of yours whose name begins with `.rwv`.

### Fixed: what only git's record of a deleted checkout has is kept before the record goes

Delete a checkout's folder by hand, and the clone still has what you staged there, the
commit it was on and a rebase stopped in it. `rwv workweave create` in the same place,
`rwv doctor --fix` over a `git worktree` of your own, `rwv update` and
`rwv doctor --fix --forget-gone-workspace` dropped that record without a word. Now what
is staged there and each commit no branch has go into a restore point first, and the
output names it. A record with a rebase, merge, cherry-pick, revert or bisect stopped in it stays,
as does one that does not read or has commits only a submodule of it has. The output
prints the lines that bring the checkout back and go on with it, and for a stopped
operation the one that drops it: `rwv doctor --fix --forget-gone-workspace <path>`.
`create` asks for every member and the project before it writes anything, where a lock
on the project's was found after the members were made. `update` and `member add` leave
such a member, do the rest and exit 3. `--forget-gone-workspace` no longer unlocks what
you locked with `git worktree lock`; `rwv doctor` names a locked record as
`record-held`, and the `git worktree unlock` line it prints works for a checkout
reached through a link too. One `rwv doctor --fix` now brings back the project's
checkout and the members' together, where it took two. `rwv workweave delete` and `rwv
member remove` dropped, with nothing kept, the record of a checkout you had made inside
one they removed and then deleted by hand; it stays, and `rwv doctor` names it.

### Changed: `rwv switch` asks about every file in its way before anything moves

A new or ignored file that stood where a member's branch brings one stopped `rwv switch`
only once the project was on the new branch: the project was on one branch and that
member on another. `rwv switch` and `rwv branch create` now look at every member first,
and refuse whole. A new file with the very bytes the branch brings is no longer in the
way, for `rwv update` and `rwv pull` neither.

A changed `Cargo.lock`, or another tool's lock file, no longer stops a switch or a pull. What stood
there is kept in a restore point, the output names it with the line that brings it back,
and the lock file of the commit it moves to comes. One that `rwv` wrote itself is written over as it
is.

Where git fails at a move that nothing was in the way of, because a hook of yours refused
it or a file's contents can't be fetched into a partial clone, `rwv` now says what git
said. It said that the checkout "moved since it was read".

### Changed: `rwv update` takes a member along whose submodule has work of yours in it

An edit, a new file or a commit of your own in a submodule kept its whole member where it
was, though the move changes only the commit the member records for it. Now the member
moves and the submodule stays where it is. The output names it, and warns that until it
is moved `git commit --all` in the member records the commit the submodule stands on.

### Changed: `rwv update --remote` no longer stops half-way over an edit

With an uncommitted edit anywhere in a member, `rwv update --remote` moved the member and then
refused to write the lock, unless you gave `--dirty`. Now the edit stays as it is, the member
moves, and the lock records the commit it is at; `--dirty` is gone.

Where an edit is in a file the move would write, that member stays where it is, as before.
But the others had moved by then, and the lock wasn't written, exit 1. Now every member is
asked before one moves: the output names the one that stays and what is in its way, the lock
gets the new pins of the others and keeps its old one, and the exit status is 3. Once the
edit is out of the way, the same command takes that member along. It is the same for a
member that `--merge-upstream` or `--reset-to-upstream` would move; they refused the whole run.

A member whose branch was moved from another checkout, with an edit in a file that move
changed, is refused before any member moves; it was after.

### Changed: a reset to the upstream leaves edits that aren't in its way

`rwv pull --reset-to-upstream` and `rwv update --remote --reset-to-upstream` refused over
any edit in the checkout. Now only an edit in a file the move writes is in the way, and the others
stay as they are. `rwv pull` refuses over one; `rwv update --remote` leaves that member and
goes on.

### Fixed: a comment in `rwv.toml` no longer makes `Cargo.lock` read as out of date

`rwv doctor` said that a `Cargo.lock` may no longer match (`derived-state-stale`) after any
change of `rwv.toml`: a comment, `rwv branch set-history`, `rwv workweave set-link`, a
member's `recurse-submodules`. It says so now only after a change that such a file is made
from: a member more or less, one that becomes a `reference` or no longer is one, a pin, or a
setting of the integration that makes the file. A file that was up to date before `rwv doctor --migrate` is so after it,
and one that was not still is not.

### Fixed: `rwv cherry-pick` leaves a pin you set by name yours

After you picked a project commit in which you had set a pin with `rwv member pin`, the new
commit no longer said that the pin was yours, and the next `rwv lock` moved it on. The new
commit now says so, and it says as well where nobody can tell who set a pin.

### Changed: only `rwv fetch` takes a repo's tags, and what it deletes is kept

`rwv pull`, `rwv push`, `rwv update --remote` and the other commands that fetch brought
every tag of the server into your clone. In a clone set to prune tags (git:
`fetch.pruneTags` or `remote.<name>.pruneTags`), they also deleted each tag only you
had, without a word, and a commit that only such a tag held was then held by nothing.
Now `rwv fetch` alone brings a repo's tags, moves them or deletes them. It names each tag
it deletes and first keeps a commit that nothing else holds in a restore point, which
`rwv restore-point list` shows. So it does with the commit of a tag that the server has
elsewhere, which `rwv fetch` moves: until now your own tag of that name just went. A tag on something other than a commit stays. In the
`--json` of `rwv fetch`, `moved_tags` lists the deleted ones as `pruned`. A script that
reads a new release's tag after `rwv pull` needs `rwv fetch` now.

In a submodule, new tags still come with any command that fetches: a release may have
no other name, and a submodule moves on only from a commit that has one. No command
moves or deletes a tag there any more.

### Changed: `rwv push` names the tags it publishes

With `push.followTags` on, git sends your annotated tags along with a branch, and `rwv
push` said nothing of them. It names each one now, `rwv push --dry-run` names them before
anything goes, and `--json` lists them as `tags`.

### Changed: `rwv pull` and `rwv update` exit 3 where a pinned commit doesn't come

A lock can pin a commit that no branch of the member's server has, only a tag, or none
at all. `rwv pull`, and `rwv update` in a workweave, now ask the server once for exactly
that commit. It comes without the tag. Where the server doesn't give it, the other
members are aligned, that member stays where it is, and the output names it with git's
words, with `rwv fetch`, which also brings tags, and with the `rwv member pin` line that
pins a commit the server has. The run then exits 3. **For a script:** in the primary both
commands exited 0 there, and in a workweave they exited 1, before they had aligned the
other members.

In the `--json` of `rwv pull`, `fetched` has one record for each repo of its first fetch
and no more. The entry of 0.28.4 on a member that is listed again says that the second
fetch "stands among the others in `fetched`". That second fetch is now this question for
one commit, which moves no branch and no tag, so it has no record. A member that it
brought nothing for is in `judged`, and `rwv pull` exits 3 there where it exited 1.

### Fixed: a clone that mirrors its server keeps rwv's restore points

In a clone whose fetch line writes every ref (`remote.<name>.fetch` is `+refs/*:refs/*`),
a command that fetches could delete all of rwv's restore points in that clone, with the
work they alone held, and said nothing. That happened while no checkout of the clone was
on a branch the server has: with each one detached, for example, or on a branch of your
own. Restore points now stay. By that same line git also deletes your own branches that
the server lacks and sets the others to the server's commits. It still does, and each
branch that goes, or leaves commits behind, is now named with the commit it was at. While
a checkout is on a branch the server has, git refuses the fetch and nothing goes. The
command says so.

### Changed: what you put at the weave's root stays, and stops nothing

A file, folder or link of yours at a name `rwv` links made `rwv activate` and every
setter refuse, unless it was a link into some folder of `projects/`: that was taken for
one of `rwv`'s, and was replaced or taken away without a word. What you put there stays
now and is named, and all else is done. `rwv` takes away the links it has a record of,
and those that lead where it would link. A `go.work` of your own at the root was read
into the project's, and removed; it stays, for `rwv` no longer edits `go.work` through
the `go` tool.

### Fixed: a member's missing folder no longer drops it from the generated files

With a member's folder gone, `rwv doctor --fix` wrote the member list of `Cargo.toml`,
`package.json` and the like without it and committed that, and so did the commit of a
setter. These files stay as they are now, and the output names the folder and the
command that brings it back.

### Fixed: what you had marked for commit in `rwv.toml` or `.gitattributes` is kept

`rwv doctor --fix` and `--migrate`, which rewrite those files in a commit of their own,
replaced a version you had staged and then changed again on disk. They keep it as a
restore point first and name it.

### Changed: `rwv status` writes nothing

Where a branch had moved without a checkout's files, `rwv status` brought the files along.
It names them and leaves them; `rwv doctor --fix` brings them along.

### Changed: `rwv branch delete` asks what `rwv workweave delete` asks

- A branch whose work is in its target here goes with the network down.
- A branch others land into, or a checkout is on, stays and is named with the way on. It was
  refused, and the line printed for a checkout removed that checkout.
- A name that has only a record left is taken: the record goes.
- It asked the remotes with a fetch that also took away the copies of other branches the
  remote had dropped, a colleague's you had fetched among them. It takes no copy but that of
  the branch you delete. The same holds for `rwv workweave delete`.
- It cleared away the records of every other branch that exists nowhere. `rwv doctor` lists
  those now (`stale-branch-record`), and `rwv doctor --fix` drops them.

### Changed: `rwv branch delete` takes a branch from all repos in one step, and from the remotes after that

It went from repo to repo, so a kill or a failure in between left the branch gone in some
and standing in others. Now it goes everywhere here in one step, with its settings and its
record, or nowhere. If it's killed in the middle, the next `rwv` command that writes there finishes it and says so.

With `--delete-remote`, the branch goes here first and then at the remotes, the project's last.
Where a remote doesn't take the delete, the branch is gone here and stays there; it stayed here
too before. It's named with that remote, exit 3, its record stays, and the line printed deletes
it once the remote takes it. If somebody pushed to it meanwhile, their work stays: the delete
only ever takes what it looked at, and the later run asks again. If its work hasn't landed at
the remote, it stays there, and so does its record, which went before.

The copy of a branch that its remote no longer has goes together with the branch, and stays
where the branch stays. A delete of one branch no longer brings the others' copies up to date
unless it needs them.

Several deletes at once in one project wait for each other, but not for each other's remotes.
All of this holds for `rwv workweave delete` and `rwv land --retire`.

### Fixed: `rwv workweave delete` leaves a branch that a bisect goes back to

It deleted a branch that a `git bisect` in another checkout goes back to, and one that
another checkout may be on whose `HEAD` can't be read. It leaves the branch now, and names
the checkout with the line that ends the bisect there, or the file that can't be read.

### Fixed: rwv holds its git settings against `git -c` as well

A git alias that runs `rwv` as `git -c submodule.recurse=true <alias>` got past what rwv
sets aside, and `rwv abort`, `switch` and the like then moved a submodule over the
edits, ignored files and commits in it. So did `-c branch.<name>.mergeOptions=...` over
a merge, which then brought less than it reported. What rwv sets aside now holds against
`-c` as well as against your config files and `GIT_CONFIG_*`, for the gits git starts
too, and for a branch named with an `=` in it.

### Fixed: `rwv cherry-pick` no longer calls a different picture "already here"

Where `diff.<driver>.textconv` (or `diff.external`) shows two different binary files
alike, `rwv cherry-pick` compared the shown text, took the commit for one already held
and copied nothing. It compares what the commits hold now.

### Fixed: `core.safecrlf=true` with `core.autocrlf=true` no longer keeps rwv from committing `rwv.lock`

`rwv lock --commit`, `rwv sync` and `rwv member add` stopped at git's "LF would be replaced
by CRLF" over the file rwv itself writes, and `rwv abort` and `rwv restore-point` could not
keep the edits they were about to discard. rwv sets the check aside for those writes only;
where you commit, it stays yours.

### Changed: `rwv lock` leaves a pin you set by name where you put it

After `rwv member pin <member> <rev>` the next `rwv lock` moved the pin on to what was
checked out, and so did `rwv update --remote`, `--commit` or not, without a word that
it was yours. A pin typed into `rwv.lock` went the same way. Now such a pin stays,
whatever is checked out later, and every run names it, with `rwv member pin <member>
HEAD --commit`, which pins what is checked out and lets the pin go on with it. The other
members are recorded as before. The run exits 3 where the checkout is at another commit
than the pin it left. In a clone of the project made with `--depth`, where the commit
that set a pin may be missing, that pin stays too, with the line that fetches the rest.
A first pin, and one at the commit that is checked out, go on with the checkout. A pin
you set without `--commit` keeps its record in whichever lock commit takes it in. Where
rwv's notes of its own writes do not read, that record says that nobody can say who set
the pin, and it stays with these words until you type that line. In the
`--json` of `rwv update --remote`, `left_pins` lists the pins left. `rwv status`, `rwv push`,
`rwv land`, `rwv cherry-pick` and `rwv doctor` say of such a pin whose it is, and offer the
line that moves it where they offered `rwv lock --commit`, which left it where it was. For
`rwv push --branch <b>`, with `<b>` not checked out, each line that writes the lock now
stands behind `rwv switch <b>`; it would have written the lock of the branch you were on.

### Fixed: a commit you reword, amend or rebase no longer stops `rwv lock`, `rwv sync` and `rwv land`

After a commit of yours was in the lock, `git commit --amend`, a reword or a `git rebase
main` in that member made all three refuse with `pin backwards`, and the way out was to
pin the member by name. Now the lock follows your branch, and one line names the commit
it pinned before: `app: the lock follows your rewritten branch (it pinned
1a2b3c4d5e6f)`. It says as well which other branch's lock still pins that commit. Git
keeps the old commit for a while, as after every amend.

They still ask where nothing stands in the old commit's place: where the branch was
reset back behind it, or to what the target has. The refusal prints two lines to choose
from, the one that brings the commit back (`git merge --ff-only` or `git reset --keep`)
and `rwv member pin <member> HEAD --commit`, which says that you meant it. The pin then
goes on with the checkout. They ask too where the target has the old commit, where you
set the pin by name (`rwv lock` leaves that one and goes on), and where git no longer
knows that your branch once stood there. `rwv sync` and `rwv land` printed `<rev>` for
you to fill in; the line can be typed as it stands.

### Changed: a commit of rwv's holds its own part of a file, and never yours

`rwv member set-role`, `rwv integration set` and every other command that changes
`rwv.toml`, and `rwv lock --commit` beside an edited one, committed `Cargo.toml`,
`package.json`, `pyproject.toml` or the `.code-workspace` whole: a `[profile.release]`
you were trying out went in under "member set-role". Now rwv's part of the file goes in
and yours stays uncommitted, or marked for commit where you had marked it, and is named.
Beside another edit of yours in `rwv.toml`, rwv's part was rewritten on disk and left out
of the commit without a word. It goes in now, made from the `rwv.toml` that is committed.

### Changed: a tool's lock file goes into a commit only where the same command made it

`rwv member set-role` and the other commands that change `rwv.toml`, and `rwv lock
--commit` with an edited one, committed `Cargo.lock`, `package-lock.json` and the like as
they stood, with whatever a build or a `cargo update` of yours had changed. Now such a
file goes in only where the command ran the tool itself, over a file that was as committed
or as `rwv` last wrote it. Else it stays as it is and is named. `rwv lock --commit` runs no
tool, so it takes in none. A lock made with an edit of yours in `Cargo.toml` goes in, and
the output says so.

Where a commit has a new part of `Cargo.toml` beside a `Cargo.lock` that is older, a build
with `--locked` can fail, and until now the first to say so was a red build elsewhere. The
command says it now, with the two lines that make a new lock and commit it, or with the
setting that keeps `rwv` from making one. So does a command that changes `rwv.toml` in a
workweave, where it runs no tool. It is the same for npm, pnpm and uv.

### Changed: the tools go on from a lock file you changed, and `rwv` keeps what stood there

After a `cargo update` of yours, `rwv materialize` refused, and `rwv activate`,
`rwv member add` and the like ran no integration's tool at all until you chose
between `--adopt-drifted` and `--regenerate-drifted`. The second threw your lock away for
good. `package-lock.json`, `pnpm-lock.yaml`, `uv.lock` and `go.work.sum` weren't asked
about: the tool ran over your change without a word. For all of them alike, the tool goes
on from the file as it stands now, your versions included. What you changed is kept as a
restore point first, and where the tool changes the file, the output gives the line that
brings yours back. `rwv materialize --regenerate` makes the lock files from nothing.
`rwv doctor` no longer reports a `Cargo.lock` that cargo rewrote. Where a tool left its
lock file at the weave's root instead of behind the link, and you had changed the
project's copy, that is kept the same way and the tool's taken in: `rwv` left both, and
`rwv activate` refused to switch.

### Fixed: turning an integration off keeps what you had changed in its files

`rwv integration set-enabled <x> false`, `rwv integration swap`, and `rwv materialize`
after the same edit by hand removed `Cargo.lock`, `package-lock.json` and the like, and
took `rwv`'s part out of `Cargo.toml`, with a `cargo update` or a line of yours in them
and no word of it. What isn't as `rwv` last wrote it is kept as a restore point first now,
and the output gives the line that brings it back. A file git ignores goes as before,
unless the integration was off already and you changed the file since. What nothing says
is `rwv`'s stays, is named, and the command ends with status 3. `rwv lock --commit` after
such an edit by hand committed `Cargo.toml` without `rwv`'s part and left the part in your
file; it takes it out there too, and the lock file with it.

### Fixed: a line of yours inside `rwv`'s part of a file stays

A path you put into the marked `members` of `Cargo.toml`, or any other change inside the
part `rwv` writes of a file, was written over by the next command that changes `rwv.toml`
and by `rwv doctor --fix`, without a word. It stays now while it is uncommitted. The
command goes on with everything else and names the line, and the members that are not in
the file because of it; the committed file gets `rwv`'s part without your line. Where you
mark a part as `rwv`'s yourself, what stood there is kept as a restore point first. Where
`rwv` has no notes of what it wrote, because they were deleted or did not read, it says
that nobody can say whose the change is, and leaves it until you commit the file as it is
or take the line out.

### Fixed: `rwv lock --commit` puts right a file left behind by a hand edit

A command run beside a hand edit of `rwv.toml` writes `Cargo.toml` and the like for the
edited `rwv.toml`. With the edit taken back, `rwv lock --commit` left them that way and
called them your edits. It writes them for the `rwv.toml` it commits now, and says so.

### Fixed: `rwv lock` after a landing no longer stops the next one on Windows

Under `core.autocrlf=true`, which Git for Windows sets, git writes `rwv.lock` with CRLF
when a landing moves it. The next `rwv lock` wrote the same pins with LF: `git status`
showed the file as modified with an empty diff, and the next `rwv land` refused. A lock
that differs in line endings alone is left as it is now, and `rwv lock` says that it is
unchanged.

### Changed: `rwv member pin --commit` commits the pin alone

It took every uncommitted edit of `rwv.toml` along, and did nothing of what that edit
asks for: a role set to `reference` by hand was committed and the files stayed writable.
It also took along every other pin in `rwv.lock`. Now only the member's own pin goes in,
and the rest stays and is named. `rwv lock --commit` commits all of it.

### Fixed: a command that changes `rwv.toml` keeps what you had staged

Where `rwv.toml` or `rwv.lock` was staged with one text and the file held another, the
staged text was gone after the command. It stays staged now, with the command's change
in it. And where a hook of yours refused the commit, everything you had staged in the
files the command writes was unstaged; now it is as it was. An edit of `rwv.toml` that
git is told not to look at (`--assume-unchanged`) goes into `rwv lock --commit` like any
other, where it said "nothing to commit".

### Changed: `rwv lock` refuses a lock that does not parse

Over an `rwv.lock` with conflict marks in it, or cut short, `rwv lock` wrote a new lock
without a single pin and exited 0, and `--commit` committed it. It now refuses and
leaves the file, as every other command that writes the lock did already, and says how
to get the pins back: restore the file from version control, or, where no commit has one
that reads, move it away and pin each member again with `rwv member pin <member> HEAD
--commit`.

### Fixed: `rwv lock` takes a pin only from the member's own checkout

In a workweave where a full clone, a link or another clone's checkout stood in the place
of a member's checkout, `rwv lock` recorded its commit without a word, also one that the
weave's own clone does not have, so a landing stopped over it later. It also recorded the
commit a stopped rebase, or an rwv that was killed, had left a checkout at. Where the pin
would move, both are refused now, naming what is there. `rwv update --remote` does the
same.

### Fixed: `rwv lock --commit` no longer drops what only you had staged

Where `rwv.toml` or `rwv.lock` was staged with one text and the file held another, the
commit took the file and the staged text was gone. It is now kept as a restore point
first, and named. `rwv lock --commit` also names the untracked files it leaves, and
refuses while the project repo is in a `git bisect`, before it writes anything.

### Fixed: `rwv land` no longer offers to take the target's pin back where a member lagged

Where the project here held what `main` had, and a member did not, the pin here was older
than `main`'s, though nobody had chosen it. `rwv land` refused, and the lines it printed
kept the older commit: one of them, typed as it stood, took `main`'s pin back. It says
`target` `not taken in` now, names each such member, and prints `rwv sync`, which brings it
along; `--allow-member-change` doesn't land it. A pin put back with `rwv member pin` is
offered what it was.

### Fixed: `rwv land --continue` ends a retire that was killed near its end

Where `rwv land --retire` was killed after it had removed the workweave's last checkout,
every `rwv land --continue` failed with "has no object store to hold a landing claim in".
Nothing was lost, and `rwv workweave delete` ended it, but nothing said so. `rwv land
--continue` now takes away the rest.

### Fixed: a workweave's submodule has the branches of its remote, not the primary's own

rwv makes a workweave's submodule from the primary's. git then showed the primary's own
branches there as `origin/<branch>`, so one that nobody had published looked published.
The submodule now has the remote-tracking branches the primary has fetched, and no
others. `git switch <branch>` there no longer finds a branch that only the primary has;
`git switch --detach <commit>` still reaches its commits.

### Changed: a workweave goes whole or not at all, and a file you save meanwhile isn't lost

`rwv workweave delete`, and the removal at the end of `rwv land --retire`, took the checkouts
away one after the other, then the rest, then the branches. Ctrl-C or a kill in between left
half a workweave. Now all of it goes in one step, with its index entry, the branches that
landed and the record: a kill leaves it whole, or the next `rwv` command that writes there
ends it and says so.

- What you save in it while it runs stays. Saved before anything went, it's judged like
  everything else. Later, the checkout or folder it's in stays where it is and is named, with
  exit 3. That folder is no workweave any more; what is in it is yours. With
  `--discard-unpublished` or `--discard-unrecognized`, which discard for good, the delete
  stops where something changed while it ran, and prints the line again.
- A refused delete has changed nothing, not even the mode of a folder.
- A workweave made from this one gets its new parent in the same step.
- A branch at a remote goes after the one here, not before it, as with `rwv branch delete`.
- A file at the workweave's root is no longer read to be deleted, so a dump of many GB goes at
  once; a pipe and a socket go too.
- No `.rwv-trash` is made beside your workweaves any more.
- `--json` has `left`, a line for each thing that came or changed meanwhile and stays.
- `rwv doctor` has no `unfinished-delete` any more. A workweave that an earlier release left
  half deleted shows as `project-checkout-gone` or with members missing: run `rwv workweave
  delete` on it again, with `--discard-uncommitted` where it asks about a missing folder.

### Changed: `rwv workweave delete` and `rwv land --retire` ask about more, and about less

Both now judge everything in the workweave in one go before they change anything, and
say what they found and the line that leads on. A refused delete leaves no trace.

**They now ask, and didn't:**

- Over an edit git was told not to look at (`skip-worktree`, `assume-unchanged`), and over
  a line you wrote in your part of a file rwv shares with you.
- Over a checkout you locked with `git worktree lock` (`locked-checkout`), before anything
  is removed or landed. The line that unlocks it is printed.
- Over a folder of a member that lost its `.git` file, whoever lists the member.
- Over a repository, a checkout or an entry at the workweave's top folder that can't be
  read. It is named, and no flag lets it go: `--discard-unpublished` did, over a repository
  inside a checkout.
- Over a repository with work in it in a folder at the workweave's root, one declared
  `disposable` or generated (`target/`) too. A full clone that no `rwv.toml` names is an
  entry nothing declares.
- Over a clone, a checkout of another clone or a link that stands in a member's place,
  whatever is in it and whatever flags you give: move it out. An untouched clone and a clean
  checkout went. One refusal names what to move and the line that ends the delete then.
- Over a folder you can't list (mode 000), with the `chmod` line that opens it: it was
  opened and its files went. A folder that is only read-only goes as before.
- Over the last copy of a branch in the submodule of a workweave made before this release,
  where it stands as `origin/<branch>`. A branch you had deleted or amended in the primary
  went without a word with the workweave. What the primary's submodule still has is not
  asked about, offline either.
- Over the remote-tracking branches of a clone that git's log no longer says came from a
  server, as after 90 days: its remotes are asked, and where one doesn't answer, it stays.
- Over the remote-tracking branches of a remote that is a folder on this machine, in a
  clone inside that came from a server, too.
- Over a tag with a message of its own (`git tag -a`) in a repository inside, where neither
  the store it was made from nor a remote has that tag. The commit under it stayed; the
  message went. A tag that is only a name goes, named, also where another tag of that name
  is on another commit there.
- Over a clone inside, made by hand from a server, that has tags with a message, as many
  releases are, and nobody worked in it: its remote is asked, so with the network down the
  delete refuses, where it went. A submodule rwv made goes offline, as the primary's has its
  tags; it used to be asked about.
- Over a commit that only `origin/<branch>` still names in a repository inside, where your
  push put it there. If the server has dropped that branch since, it was the last copy.

**They no longer ask:**

- Over a `Cargo.lock`, or another file rwv or an integration generated, that a build
  changed. Yours is kept as a restore point, and `rwv restore-point prune` clears it away.
- Over a link at the root. The link goes, named with where it led; what it leads to stays.
- Over a file or folder at the root that the `copy` list had copied, that you never changed,
  when its original changed since. In a workweave made before the upgrade it still asks.
- Over a branch that others land into, or that another checkout is on: the branch stays and
  is named, the rest goes, and the exit status is 3.
- Over a branch whose work is in its target here, when the remote doesn't answer.
- Over a workweave whose whole folder you removed by hand: what only git's record of it
  still held, a commit on no branch or staged files, is kept as a restore point and named.

**They say what goes and is kept nowhere:** how many ignored files went with each checkout
and the first few, single files such as `.env` before folders; every repository that went
with a checkout, the commits in it that only its log still named, and tags of its own; the hooks and settings a clone was set up with; what git was told for one
checkout alone (`git config --worktree`); a link you had made lead
elsewhere. Commits that only a bisect or a tool's refs in one checkout held are kept as a
restore point. Beside edits and commits that were kept stands the command that brings them
back.

The record of another branch that exists nowhere any more stays: a delete takes the record
of its own branch alone. `rwv doctor` lists such records, and `rwv doctor --fix` drops them.

Where a single member's folder is missing, a second line is printed that says it is meant
to be gone.

Where the project's folder was deleted while a rebase of `rwv sync` or `rwv land` stood
stopped in it, the branches that have not landed are named now, and the exit status is 3.

### Changed: `rwv member remove --delete` always takes the member off the list, and leaves a clone that holds something

It refused over an edit, a commit no remote has or a workweave that uses the clone, and
changed nothing; and it deleted ignored files (`.env`), your own hooks and git settings
and edits hidden from git with the only clone there was. Now the member goes off the
list, and that is committed. The clone, or in a workweave the checkout, goes only where
nothing is only in it and nothing needs it. Else it stays, the output says where and names
each thing that holds it, and the exit status is 3. Once nothing does, the same line
deletes it. [What holds a checkout](docs/reference/cli.md#what-holds-a-checkout) lists
it all; what `target`, `node_modules` and the like hold doesn't count where the
integration is enabled.

- `--delete-shared-clone` and `--discard-unpublished` are gone from this command. A clone
  you want gone with what only it holds is yours to delete by hand; that breaks each
  checkout that stands on it.
- `user.name` and `user.email` set in a clone go with it and are printed, to be typed again.
  Any other setting of yours keeps it, and only its name is printed.
- No fetch goes before it: your remote-tracking branches stay as they were, where the old
  command pruned them and could then refuse.
- A checkout on no branch goes where another branch of the clone has its commit; it used
  to be asked about.
- What changed after it was judged and before it was removed stays, named with that, and the
  exit status is 3. A removal that began and failed ends with 1.
- In the place of a workweave's checkout, a link goes and what it leads to stays; a
  checkout of another clone stays, named, where all its files were deleted and the command
  then failed.
- A checkout whose folder is missing is named, with what git's record of it holds.
- `rwv doctor --all` reports a clone that no project lists as a warning, and exits 0 over it.
  With `--fix` it clears what operations left in such a clone, as it does in a member's.

The same answer now meets the workweave's checkout of a member that `rwv sync`, `rwv land`
or `rwv pull` drops: an ignored file (`.env`) or a hidden edit, which went with it without a
word, keeps it, and the command exits 3 over a checkout that stays, where it exited 1. The
price is that a file such as `.idea/` or `dist/` that git ignores and no enabled integration
writes keeps it too. In `--json`, a `prune-refused` member has the fields of a `left` one
(`holds`, `listed_by`, `remove`) in place of `refusal`, `refused` and `message`. `rwv land
--retire` says nothing of such a checkout by itself: it goes with the workweave.

### Changed: a `rwv land --retire` that can't remove the workweave is done, and says "left"

It stopped with the landing done and waited for `rwv land --continue`. Now the landing
ends, what holds the workweave is named with the `rwv workweave delete` line that goes
on, and the exit status is 3. An edit in a member, a commit on no branch, a locked
checkout and a missing folder still refuse before anything lands, and what else will
hold the workweave is named beforehand. `rwv land --continue` no longer takes
`--discard-unlanded`, `--discard-unpublished` and `--discard-unrecognized`: a script that
passes them runs the printed `rwv workweave delete` line instead.

### Fixed: `rwv workweave delete --json` and `rwv branch delete --json` name three more reasons

`survivors` can carry `dependents`, `checked-out` and `unread` beside the reasons it had.

### Fixed: an operation comes to its end over a folder in which you ran `git init`

Where an untracked folder in a repo was itself a git repository without a commit yet,
`rwv abort` failed there with "does not have a commit checked out", exit 1, and again
every time, until you moved the folder or made a commit in it. Everything else that
keeps your edits in a restore point failed the same way: `rwv restore-point restore`,
`rwv workweave delete --discard-uncommitted` over an empty one, `rwv doctor --fix`
where it rewrites `rwv.toml`. They now come to their end. The folder stays, but for
`rwv workweave delete`, which removes the whole checkout and names the folder.

A repository of your own inside a repo, with or without a commit, is no longer part of
a restore point. One with a commit was in it by the id of that commit alone, and
bringing it back made an empty folder.

### Fixed: a repository of yours that stands in the way of a file is never deleted

Where you had cloned or run `git init` in a place that rwv writes a file to, three
commands deleted that repository with its commits, exit 0, and said that what stood there
was kept: `rwv abort`, `rwv restore-point restore` and
`rwv doctor --fix --set-aside-edited-drift`. They now refuse before they write anything,
exit 1, and name the repository to move out of the way first; an ignored one too, and one
you had staged. The same holds when one of them is run again after it was killed. For
`rwv abort` it holds for every repo of the operation: none is put back until the
repository has moved.

A submodule in such a place is in the way only where something of it would go with its
folder. One with edits or files no commit holds, ignored ones too, is refused, where
`rwv abort` deleted them; for ignored files alone the refusal names the command that
deletes them. So is one whose commits lie in its own folder, as after `git submodule add`
of a clone that was there already; the refusal names the `git submodule absorbgitdirs`
command that moves them into the repo around it. The commits of any other submodule stay.
One whose recorded commit only moves, or that the other side does not have, is in nobody's
way: its folder stays as it is, with your edits and ignored files.

`rwv restore-point restore`, with `--whole` or no path named, says of a file it leaves
because a repository of yours stands in its place that it is left.

### Fixed: `rwv abort` comes to its end over a clone or a submodule you had staged

Where a clone of yours was staged (`git add -A` does that), `rwv abort` stopped halfway
with "could not lookup name for submodule", exit 1, and again every time. It now takes the
clone out of what is staged and leaves its folder. A submodule you had just added kept its
folder in some repos and lost it, edits included, in others; it now stays in all of them.
Abort also stopped for good over a file whose edit was staged while the file itself was as
committed.

### Fixed: `rwv abort` takes no other file away with a new one named like a pattern

With git 2.50, where a new file such as `[id].tsx` was staged, `rwv abort` also deleted a
committed `i.tsx` or `d.tsx` beside it.

### Fixed: `rwv abort` keeps an edit in a file git was told not to look at

Where `rwv abort` went over a file you had marked assume-unchanged or skip-worktree, your
edit in it was lost, or the abort stopped halfway, exit 1, and again every time. The edit
is now in the restore point with your others. The file has lost its mark afterwards; abort
names it, with the command that sets the mark again once the edit is back.

### Fixed: what `rwv abort` keeps of a repo is all in one restore point

Where you had edited one file and another stood in the way of a file abort puts back,
the restore point held the second only: what it had kept first was written over. So
did an ignored file you had taken out of what git tracks: it was in none. Abort now keeps
everything once, before it writes in that repo.

### Fixed: an edit outside a sparse checkout's folders was lost, though `rwv` said it was kept

In a checkout made sparse with `git sparse-checkout`, a file can stand outside the folders
you chose, for example one you wrote there by hand. If git tracked it and you had edited it,
`rwv workweave delete --discard-uncommitted` said that your edits were kept, and deleted the
checkout. The restore point had that file as it was committed, so **your edit was lost for
good**. What `rwv restore-point restore` and `rwv doctor --fix --set-aside-edited-drift` and
`--merge-edited-drift` keep first lacked it as well, without a word. Where the file was new to
git, `rwv abort` and the other commands that keep edits stopped with git's error instead.

Restore points now hold such files, edited or new. One that an earlier release made still
lacks them.

### Fixed: `rwv restore-point restore -- <path>` no longer passes over a name in silence

A path that was not a file's exact name, such as `./notes.md`, `src/` or a misspelled one,
brought nothing back, exit 0, and all you read was that what stood is kept. A folder now
brings back what the restore point holds in it, and `.` everything. A name that neither the
restore point nor the repo has is refused before anything is written, exit 1. Paths are
still read from the repo's top; where you stand in a folder of the repo and the name would
fit there, the refusal says which path that is. Where nothing differs, it says so.

### Changed: `rwv doctor --fix` leaves a clone that stands in a checkout's place

Where a full clone stood in a workweave in place of a member's linked checkout,
`rwv doctor --fix` renamed it to `.<repo>.rwv-replaced` and made a new checkout. git's
record of the checkout that had stood there before went with that, and with it what you
had staged there, and a commit on no branch, without a word. Now the clone stays where it
is, whatever it holds, and so does the record. Move the clone out of the workweave and
`rwv doctor --fix` brings the checkout back, staged files and all. Where checkouts of its
own are linked to the clone, `rwv doctor` prints the `git worktree repair` line that links
them to it again after the move. While the clone stands there, `rwv doctor --fix` exits 1,
also where it holds nothing of its own; it exited 0 after renaming one. In `--json` the
finding has two new fields, `linked_checkouts` and `link`.

### Fixed: `rwv doctor --fix` writes nothing in a repository that isn't the workweave's

In a clone that stood in a checkout's place, and in a checkout of another clone, `rwv
doctor --fix` took the write permission off the files of a `reference` member and left a
note of its own in `.git`, also where a link led to it. In a checkout of another clone it
checked out empty submodules too. It leaves both as they are, and `rwv doctor` no longer
reports their permissions or submodules, only what stands there.

### Fixed: a `commit.gpgSign` that git can't read no longer makes `rwv` commit unsigned

Where `commit.gpgSign` had a value that is neither yes nor no, such as a mistyped `ture`,
`git commit` refuses, but `rwv` took it for no: `rwv lock --commit` and the other commands
that commit for you made their commit unsigned, without a word. They refuse now, in git's
own words, which name the value.

## 0.28.4

### Fixed: the commands rwv prints run in Command Prompt too

Some lines rwv prints for you to type did not run in Command Prompt on Windows:
`mkdir -p` ended with "The syntax of the command is incorrect" where the folder was
unquoted, and made an empty folder named `-p` where it was quoted; paths and
patterns in single quotes (`'glob:*/org/a'`, a path with a space) reached git or rwv
with the quotes in them; and the two `git config --global` lines for a missing
identity were joined by `&&`, which PowerShell 5 refuses. rwv now says in words what
everybody knows how to do: it names the folder to delete, the link to take away, or
the folder to make again, and prints no `rm`, `mkdir` or `del` line. What it still
prints is one command to a line, in double quotes where a word needs them, which
Command Prompt, PowerShell and a POSIX shell each read as one word. A pin that
cannot be reached prints the url of the remote to add where it printed
`<url>`, and `rwv push --branch` names the workspace that holds the branch in the
line that takes in a repo that is only behind.

### Fixed: `rwv pull` finds the pin of a member it lists again whose clone is already here

Where a pulled `rwv.toml` listed a member again whose clone an earlier drop had left
in place, and its upstream had moved since, `rwv pull` exited 0 with "pin unreachable",
because it had fetched the members it listed before the project branch moved. A second
`rwv pull` fixed it, and nothing said so. After the project branch moves, `rwv pull` now
also fetches each member whose clone is already here and lacks the commit the lock pins,
and no other: that fetch stands among the others in `fetched` of `--json`, and
`--merge-upstream`, `--reset-to-upstream` and `--continue` do the same. Where it cannot
reach one, `rwv pull` exits 1 naming it and `rwv fetch`; the project branch has moved by
then, and `rwv update` follows. 0.28.3 had this after a drop by `rwv pull`; since a
landing leaves the clone too now, it would have come up more often.

### Fixed: landing, syncing or pulling no longer deletes your clone of a member that was removed

Where a workweave had removed a member with `rwv member remove <member> --delete`,
`rwv land` also deleted the primary's clone of it, the only one there was, with its
ignored files (`.env`), your own hooks and edits hidden with `git update-index
--skip-worktree`, in one line that named none of them and with no restore point.
`rwv sync` in the primary did the same, and `rwv pull --merge-upstream`.

The clone now stays where it is, whatever it holds. The output says where, counts
what in it is nowhere else and names the first few, and prints the command that
deletes it: `rwv member remove <member> --delete`. A clone another project lists
stays too, and that project is named in place of the command. `rwv pull` says all
this now as well. The exit status is 0 also where the clone holds edits, over which
`rwv sync` exited 1. In `--json`, `left` is a new `kind` in `members`, and a new
list in `project` of `rwv pull`. Scripts that relied on the clone being gone have
to run the command.

`rwv member remove <member> --delete` in the primary still deletes ignored files,
hooks and hidden edits without asking, and now names them. Both name those in the
clone's submodules, checked out or not, and in clones inside it, at any depth, each
under the submodule or clone it is in.

### Fixed: `rwv abort`'s last line no longer says every repo is back where one is not

Where you committed in a repo, detached it, or deleted its folder while an
operation stood stopped, `rwv abort` left that repo where it stood but still
ended with "every repo the operation moved is back as it was". It now ends with
"every other repo the operation moved is back as it was; left where each
stands:" and names each repo it left, with "(its checkout is missing)" where
the folder is gone and the operation had saved its starting state, or its own
record says it moved the repo; a member that was never cloned here is not named.
A checkout a landing moved in a third workweave is named too, as missing or as
off the branch. Where every repo is back, the line is as before.

### Fixed: clearing what a killed command left no longer drops another workweave's record

Where `rwv doctor --fix --merge-edited-drift` (or a command like it) was killed and
you ran it again, git's records of every workweave folder that had been deleted
by hand went with the leftovers, along with the files staged in them and commits
on no branch, and nothing said so. Clearing the leftovers now removes the
leftover folders only.

### Fixed: `rwv push --overwrite` no longer takes a colleague's commit off the server unasked

Where a colleague had pushed onto your branch since your last push, `--overwrite`
replaced their commit along with your old one, exited 0 and named neither the
commit nor the restore point that held it. It now refuses before anything is
pushed when the push branch is at a commit your branch never held (`push-branch`
`foreign tip`), and lists each such commit with its author. The refusal prints
the line that merges them in and the one that replaces them, `rwv push
--overwrite <repo>=<id>`, which runs only while the push branch is at that
commit. What counts as held is your branch's log in this clone and its `rebased`
restore points, so where the clone keeps no log of the branch, or the log
expired, it asks too. What `rwv abort` took back does not count: a colleague's
commit that was merged in and aborted again is still asked about, and so, once,
is a commit of your own that you pushed while the operation stood stopped and
that the abort then took off your branch.

Pushing over your own old commits needs nothing new. The output now names the
commit that was replaced and the restore point that holds it, on a line of its
own and as `replaced` in `--json`. A repo whose path holds `=` is named with the
commit's id, `<repo>=<id>`; without it, the flag is refused and says so.

### Fixed: the lines a refused `rwv push` prints act on the branch and repos you pushed

A push run with `--branch`, `--role` or `--repo` printed its `--overwrite` line
without them, so typed as printed it judged the checked-out branch, or more repos
than you had named. The line now repeats them. The merge and reset lines name the
workspace that has the branch checked out where it isn't this one, or start with
the `rwv switch` to it where none has; before, they ran on the branch checked out
here and could end without having done anything.

### Fixed: a clean submodule goes along with every sync, not every second one

A submodule nobody had touched moved along with the first `rwv sync`, `rwv land` or
`rwv pull` that took in a new commit of it, and was left behind by the next,
with a warning that no branch, tag or remote's copy in its store held the commit
it stood on. `rwv sync`, `rwv lock` and `rwv land` then refused with `edits`
`submodule behind` until you typed the `git` line they printed. A submodule on a
commit that the commit its member records contains is now moved along, as the
refusals already said it could be. One standing on a commit of its own that the
recorded one does not contain, on a branch, with edits, in an operation in
progress, or whose recorded commit is held nowhere here, is left where it stands,
as before; so is one with an ignored file in the way, as the next entry says. A
workweave an earlier release left in that state still refuses, and the line it
prints is needed once; after that the submodule goes along.

### Fixed: moving a submodule along no longer overwrites a file git ignores in it

Where a submodule held an ignored file (`.env`) and the commit its member now
records has a file of that name, `rwv sync`, `rwv land`, `rwv pull` and `rwv update`
moved the submodule and replaced your file with that one, exited 0 and said nothing.
0.28.3 did so too. The submodule is now left where it stands, with a warning that
names the file, as rwv refuses in the same case for a member itself. Move or remove
the file, then run the `git` line the warning prints, which refuses while the file
is there. The refusal `edits` `submodule behind` names the file too, and prints no
line that would overwrite it. Where the submodule does not hold the recorded commit
yet, rwv cannot name the file: the refusal then says that moving the submodule
overwrites an ignored file of the same name. An ignored file the new commit has nothing
in place of is no obstacle.

### Fixed: a branch's `mergeOptions` in your git config no longer reaches rwv's merges

Where your git config sets `branch.<name>.mergeOptions`, rwv's own merges took it. With
`--squash`, `rwv pull` said it took the branch and moved nothing, the new files only
staged, exit 0; `rwv sync`, `rwv land` and `rwv update --remote` failed where they merge.
With `--no-commit` they stopped on a merge conflict that was none, and with `-s ours` a
landing left the feature's files out of the target. 0.28.3 did all this too. rwv's
merges now set it aside. The merges you type yourself still take it, and so do rwv's
where the setting comes from a `-c` of a git command that runs rwv, such as an alias.

### Fixed: with git's `submodule.recurse` on, a command no longer takes your work out of a submodule

Where your git config sets `submodule.recurse=true`, the git that rwv starts moved
submodules by itself, and said nothing. `rwv abort` threw away the edits you had made
in a member's submodule since the operation stopped, in no restore point, under "every
repo the operation moved is back as it was"; a commit made there on no branch was left
without a name. `rwv switch` and `rwv update --remote --reset-to-upstream` replaced a
file git ignores (`.env`) with the one of that name in the new commit, and `rwv sync`,
`rwv pull` and `rwv land` did that in a submodule of a submodule. 0.28.3 did all this
too. `rwv sync --reset-to-target` and `rwv abort` could also fail halfway there, where a
submodule did not hold the commit yet.

rwv now moves submodules the same way whatever your git config says: one that is clean
goes along with its member, and one that holds edits, commits without a name or a file in
the way stays, with a warning that says why. The `git` lines rwv prints to move a
submodule set the setting aside too; typed as printed, they threw away edits in a
submodule of that submodule. A `-c submodule.recurse=true` of a git command that runs rwv,
such as an alias, still counts. What a fetch or a push does with submodules is as you set
it. Hooks that git runs under an rwv command read the setting as off, `pre-push` as you
set it.

Two commands bring submodules along that did not without the setting. `rwv abort` does,
and its last line names each one it left. It passes over the submodules, and does not name
them, of a member with `recurse-submodules = false`, of a workweave a landing moved beside
the two it is between, and where an abort that was cut short had put the member back
already. `rwv update --remote` does for each member it advances, where it stopped at the
lock with `edits` `submodule behind`. It still stops there where an earlier run advanced
the member and failed on another one; `rwv update` then brings the submodule along.

## 0.28.3

### Upgrade: from 0.28.2 to this release

**Run `rwv doctor --migrate` once in each weave, from anywhere in it.** It rewrites
one line in the git config of each project's clone, the command that merges
`rwv.lock`: see the first entry below. Until then every verb that writes a project
refuses there and names that command; nothing is lost by waiting. `rwv.toml`,
`rwv.lock`, the markers, the workweave index and the record of a stopped operation
keep the form they have in 0.28.2, and this release continues, once migrated, or
aborts an operation 0.28.2 stopped. From an earlier release, read 0.28.2's Upgrade section first.

1. **Scripts that pass `--discard-unpublished`.** It now also deletes the edits in submodules and in clones inside a checkout, for good. Take the flag out where that isn't meant.
2. **Scripts that delete workweaves.** A clone with work in it inside a checkout now refuses, and some build tools leave such clones: see "a checkout is not removed over a clone inside it" below. So does any clone or submodule whose remote is a folder on this machine that is not there now, even one nobody worked in. `rwv workweave delete` and `rwv land --retire` refuse too over files of yours in `projects/` beside the project, and over a clone that `rwv doctor --fix` moved aside, until they are gone or `--discard-unrecognized` is given; and, whatever flag is given, where the folder of a checkout was deleted by hand and git still has the record of it, until it is back.
3. **Scripts that run `rwv member remove --delete`.** At the primary it now refuses while the `rwv.toml` of any project in the weave cannot be read, and over a clone that a link makes another weave's too; in a workweave, over a full clone in the member's place.
4. **Scripts that run `rwv cherry-pick`.** Where a file is in the way of a commit it now stops with exit 1, where it left the commit out and exited 0.
5. **After `rwv adopt`.** The other weave's clone of a member this weave has already now stays on disk. Remove it with the command adopt prints. In `--json`, `kept` now means that both clones stay, and `shared`, that the two weaves use one clone, is new.
6. **Scripts that run `rwv land`, `rwv sync` or `rwv pull --merge-upstream`.** Where one side took back the pin of a `dependency` or `reference` member and the other moved it on, or the side you take in removed a member whose pin you moved, they now refuse with `pin` `unmerged` before anything moves, where one side won without a question. `rwv land` also stops with exit 1 where a member's folder was deleted by hand in the workweave it lands into and git still has work of it, staged or on no branch; it made the folder anew without that work and exited 0.
7. **Scripts that run `rwv doctor`.** A workweave whose project folder is gone, and that rwv had not begun to delete, is `project-checkout-gone` in `--json`, no longer `unfinished-delete`, and `--fix` brings the folder back, where it deleted the workweave. `--fix` also no longer removes a copy of a workweave: `removable` of the finding `duplicate-name` is always empty.
8. **Scripts that read the state of a refusal.** Edits in a submodule stop the removal of its checkout as `dropped-repo-has-unique-commits`, where it was `edits` `dirty`. `edits` `submodule at another commit` is new, and is said in part of the cases that were `submodule behind`.
9. **Going back to 0.28.2.** A removal that this release was stopped in has to be finished by this release: 0.28.2 cannot read its record. 0.28.2 refuses in a weave this release has migrated until its own `rwv doctor --migrate` has put the old command back.

### Breaking: a merge that finds no `rwv` marks the conflict in `rwv.lock`

git runs `rwv` to merge `rwv.lock` in a merge you make by hand. Where it found no
`rwv` on the `PATH`, in a graphical git client for example, it reported a conflict,
but left your side alone in the file with no conflict marks, and a commit dropped the
other side's pins. The command in the clone's config now lets git merge the text
then, so both sides stand between marks. A clone made by an earlier release has the
old command and is refused as `unmigrated` `lock-driver` until `rwv doctor --migrate`
rewrites it. `rwv lock --merge-driver` ends with 3 where it left the lock conflicted,
and with 1 only where it failed.

### Changed: a checkout is not removed over a clone inside it that holds work

A repository cloned or made inside a member's checkout went with the
workweave, unpushed commits and all: without a word where the member ignored
its directory, and under `--discard-uncommitted` with a line saying it was kept,
though the restore point held none of it. `rwv workweave delete`, `rwv land
--retire` and `rwv member remove --delete` now ask such a repository what they
ask a submodule. They refuse while it holds commits, tags, stashes, edits or
untracked files no remote has (`dropped-repo-has-unique-commits`), one line for
each repository. A clone nobody worked in goes as before, offline too where all it
has is on a branch it fetched. Its remotes are asked only about a commit or a tag
that is on none, as in a mirror or a clone at a tag off every branch, and what they
have goes as well. A remote that does not answer within 20 seconds, or
that wants a password typed, refuses (`remotes-unconfirmed`): rwv could not ask.
A rollback or abort that meets a repository with work in it keeps the checkout
and names it.

A remote that is a folder on this machine is always looked at, where git would
fetch it from with `insteadOf` applied. Where no repository stands there now, or
it goes with the same removal, or it cannot be read, it counts as no remote, and
the refusal says which. So a clone stays whose source was moved away or deleted,
and so do two clones that have only each other, in one checkout or in two, and
one whose remote is a bundle file or a partial clone. A folder that is not there
may be on a disk that is not mounted: once it is back, the same line looks again.
A clone of a mirror in the same checkout goes without a word where the mirror's
own remote has it all. A clone that is pushed to another URL than it is fetched
from, or to a second one, is not taken for published by the push: the remote is
asked.

One thing stays as it is on purpose, so that clones can go with the network
down: a server is not asked about what a clone last fetched from it or pushed to
it. If the server has dropped that branch since, the clone goes though its
commits may be nowhere else. Run `git fetch --prune` in the clone first where
that may be.

Some tools write into the repositories they clone, and those refuse now where
the clone is inside a checkout, though nobody worked in it: bundler with a git
gem in `vendor/bundle`, uv with a git dependency and its cache in the checkout, cargo with a git dependency and `CARGO_HOME` in the
checkout, CMake's `FetchContent` with a patch step, meson's git wraps. So does
one that a test run left under `target/`. Move the repository out of the
checkout, or commit and publish what you want to keep, or let all of it go with
`--discard-unpublished`; the refusal prints the line.

### Changed: a workweave with a checkout whose folder you deleted is not deleted until it is back

Where the folder of a member's or the project's checkout in a workweave was deleted by
hand, git still has the record of that checkout: the commit it was on and what was
staged there. `rwv workweave delete` removed the workweave and dropped that record
without a word, and with it staged work and commits on no branch; so did `rwv land
--retire`, where the branch had nothing left to land. They now refuse
(`workweave-drift`) before they remove anything, and `rwv land --retire` before it
lands anything. The refusal names the commands that bring the folder back: `rwv
update` for a member, three git commands for the project. Then the checkout is judged
as any other. A record git cannot read still goes with the workweave.

### Changed: `--discard-unpublished` lets the edits in a submodule go

`rwv workweave delete`, `rwv land --continue` and `rwv member remove --delete`
refused over edits or untracked files in a submodule whatever flag they were
given. With `--discard-unpublished` they now remove them with the commits no
remote has, for good and with no restore point, and print what goes: a script
that passes the flag already loses such edits where it used to stop. Without the
flag they refuse as before, now as `dropped-repo-has-unique-commits` with one line
for each submodule, where it was `edits dirty`. A clone inside a checkout is
treated the same.

### Changed: `rwv doctor --fix` never removes a copy of a workweave

`rwv doctor --fix` removed a second copy of a workweave, such as a `cp -a` leaves,
where git listed no change and no untracked file in it. What it did not ask for
went with the copy: files git ignores, such as a `.env`, work in submodules, and
edits in files marked skip-worktree. It now leaves every copy, says what git
lists as changed in it, and prints the command that removes it, for when you need
nothing in it. `rwv workweave delete`, which refuses while a copy stands, prints
the same command. In `--json`, `removable` of the finding `duplicate-name` stays
and is always an empty list.

### Changed: `rwv doctor --fix` moves a full clone aside and no longer removes it

Where a full clone stood in a workweave in place of a linked checkout,
`rwv doctor --fix` replaced it and removed it, once it found no commit, edit,
untracked file or ignored file of its own in it. An edit in a file marked
skip-worktree, or work in a submodule that git is told to ignore, went with it, and
with `status.showUntrackedFiles = no` in your git config so did an ignored file, such
as a `.env`: git lists none then. Ignored files are now found whatever that setting
says, and refuse as they do without it. Where the clone holds none of all that, the
fix now renames it to `.<repo>.rwv-replaced` beside the new checkout, says so, and
prints the command that removes it, for when you need nothing in it.
While it stands, `rwv workweave delete` and `rwv land --retire` refuse and name
it, and `--discard-unrecognized` removes it with the workweave. What only that
clone holds, such as a stash or an edit made since, refuses again until
`--discard-unpublished` lets it go. A clone that is reached through a link, so
that it may be another weave's, is left alone and the link is named.

### Changed: `rwv adopt` no longer removes the other weave's clone

Where this weave already had a member's clone, `rwv adopt` removed the incoming
one once it had compared commits, branches and edits. What it did not compare
went with the clone: files git ignores, such as a `.env`, work in submodules, and
commits that this weave's clone only borrowed from it. It now leaves every such
clone where it stands and prints the command that removes it, for when you need
nothing in it. Until then `rwv doctor` in the other weave reports it as an
`orphaned-clone`, which `--fix` leaves alone. Where this weave's clone borrows objects from it, or a link leads
to it, it says so and prints no command. In `--json`,
`kept` now means that both clones stay. It refuses where it did before, but for a
clone the two weaves share, below.

### Fixed: a project named in several parts lands, and its sync stops where it should

In a project whose name has more than one part (`a/b`), `rwv land` always
refused with "checkout in another workspace (the primary)", though nothing was
wrong there, so work in such a project could not land, `rwv land --retire`
could not retire its workweave, and `rwv workweave delete` then stopped on the
unlanded work. `rwv sync` also took in a branch that a landing standing in
another workspace had moved only in part, which it refuses in a project with a
one-part name. The same lookup is made in the places that name the workspace
holding a branch (`rwv sync`, a stack of branches, the lines that say where to
run a fix), so they read the workspace right in a project of any number of
parts.

### Fixed: `rwv adopt` moves no clone that may be another's

Where a link in the other weave led to a clone in a third one, `rwv adopt` moved
that clone here, and the third weave was left without it. It now refuses, names
the link, and says how to get a clone of your own. It refuses too while a project
that stays in the other weave cannot be read, because its `rwv.toml` does not
parse or its disk is not mounted: that project may list the clone, and it moved
without a word.

### Fixed: `rwv adopt` keeps a clone that the two weaves share

Where a folder of the other weave was a link to the same folder of this one, so
that both weaves used one clone, `rwv adopt` took the clone for a second copy,
said that it held nothing this weave's clone lacks, and removed it: the only
clone, with its unpushed commits, its edits and the files git ignores. It now
sees that the two are one and leaves the clone and the link as they are, also
when `--continue` finishes an adoption that 0.28.2 began. A workweave linked to
the shared clone, or an edit in it, no longer refuses the adoption, nor does a
clone that no project of this weave lists yet. `--json` says `shared` for such a
member.

Where a link put there after an adoption had stopped led from one weave's place
for a clone to the other's, `--continue` or `rwv abort` could take the two for
copies and remove the only clone. Both now refuse and ask you to take the link
away.

### Fixed: a commit made in a submodule is no longer called "behind", nor is a command named that loses it

A commit made in a member's submodule where git leaves you, on no branch, was
reported as `edits submodule behind`, and the one way named was `git submodule
update --checkout`. That moved the submodule off the commit, which then had no
name, and the next `rwv workweave delete` removed it without a word. The line
`rwv sync`, `land`, `pull` and `update` print for a submodule they leave where
it stands named a `git checkout --detach` that did the same. Both now say how
many commits the submodule is beyond the recorded one, or behind it, or that
the two have parted. Where no branch, tag or remote's copy holds its commits,
the ways named are a branch, to publish, and recording the commit in the
member, to publish too; a stash does not count, since it goes when it is taken
back. While a rebase, merge, cherry-pick, revert or bisect is in progress in
the submodule, only ending it is named. Where a move loses nothing, it is named
first; recording instead would undo the change if it was the member that moved.
`submodule behind` is said only where the recorded commit has all the submodule
has; the rest is the new state `edits submodule at another commit`.

Those verbs now also leave a submodule where it stands in two cases in which
they used to move it. One: only a stash, or another ref that is no branch, tag
or remote's copy, holds its commits; they would be lost once that ref goes. The
other: a rebase, merge, cherry-pick, revert or bisect is in progress in it;
moving it in the middle of a bisect had `git bisect` judge the wrong commit.

### Fixed: a `rwv workweave create` that fails takes back only what it made

When `rwv workweave create` failed, for example because a `post-checkout` hook
exited 1, it deleted the whole workweave directory, and with it whatever you had
put there while it ran: a file saved beside the checkouts, edits in a checkout
whose restore point could not be written, a commit made in a checkout on no
branch. It now takes each checkout out as `rwv workweave delete` does, keeping
your edits and commits in a restore point or on their branch, and removes beside
them only what the create wrote itself. Anything else stays where you put it, a
file under a `disposable` path included. Where a link has taken a checkout's
place, nothing behind the link is touched. The error names each thing that stays
and why, each restore point made, also where taking the checkout out then
failed, and the commands that clear the way for creating the workweave again.
It no longer sends you to `rwv doctor --fix` where nothing is left to finish.
A create that fails with nothing of yours in the way still leaves nothing
behind.

### Fixed: `rwv workweave create` no longer copies through a link

A `[workweave]` `copy` entry whose place held a link, or sat below a linked
directory, was copied through it. Where the link led to the primary's own file,
that file was emptied. The create now writes nothing at a link or through one:
the link stays, one line names it and says the primary's was not copied, and the
create goes on. A tracked link the primary holds as well passes without a word.
Everything else is copied as before, over what the checkout or a hook put there.

### Fixed: removing a member's checkout takes nothing out through a link

Where you had moved a member's checkout away and put a link in its place, or in
the place of a directory above it, `rwv member remove <repo> --delete` in a
workweave emptied what the link led to: the primary's clone, another workweave's
checkout, or a repository elsewhere, with every file git ignores there. It now
refuses before it touches anything unless what stands at the path is the
checkout registered there, and names the link, where it leads and the way on. A
checkout held by `git worktree lock` is left whole: its files used to go before
git refused.

Where such a link stood, `rwv workweave delete`, `rwv land --retire`, `rwv branch
delete` and others printed `git worktree remove` for that place. Git follows the
link and empties what it leads to, so no refusal names that command there any
more: each names the link and how to go on once it is gone.

A workweave whose own directory is a link is refused too, by
`rwv workweave delete`, `rwv land --retire` and `rwv member remove --delete`.
Where a link to another workweave stood there, `rwv workweave delete` deleted
that other one whole. A workweave moved elsewhere with a link left in its place
is now refused by name, with the commands that put it back; every other verb
works in it as before. `rwv doctor --fix` keeps the record of such a workweave
and says what the link leads to. `rwv -w <name>` refuses there as well where the link
leads to another workweave, which it used to act on.

Earlier releases also wrote into the index where such a link led, so that two
workweaves could be recorded at one directory, and deleting the one deleted the
other even after the link was gone. Deleting either is now refused and
`rwv doctor` reports it; `rwv doctor --fix` records each at its own directory
again.

### Fixed: `rwv member remove --delete` leaves a clone that is another's too

Where a link led to the clone, `rwv member remove --delete` in the primary weave
deleted it, with every file git ignores there, even when it stood in another
weave, or was the clone of another path this weave lists. It now refuses, names
the link or the other path, and changes nothing; the same command without
`--delete` takes the member out and leaves the clone. A clone on another disk
that only this weave uses goes as before.

It also deleted a clone while another project here could not be read, though that
project may list the clone too: its `rwv.toml` did not parse, or its folder was a
link to a disk that was not mounted. It now refuses and names the file or the
link.

A file saved in the clone while its remotes were being asked was deleted with it.
The removal now refuses and keeps the clone.

### Fixed: a deletion typed in the place of one workweave no longer takes another

Where a workweave had been moved away and a link to another one stood in its
place, `rwv land --retire` typed there retired the other, and `rwv member remove
--delete` took its checkout. Both now refuse, and so does the `rwv land
--continue` of a landing that retires: they name the two places and how to run the
command for the one or the other. It is the same where the link leads to a
workweave of another weave. Every other verb goes on in the one it leads to.

### Fixed: finishing a removal that was cut short leaves files you put there since

Where a kill stopped rwv part way through removing a checkout, and you had
cleared the folder that was left and started something new in it,
`rwv doctor --fix`, `rwv land --continue` and `rwv abort` deleted that too. They
now leave a folder that is not empty and say to move it away; run again after
that, each finishes as before. `rwv member remove --delete` finishes such a
removal too, as `rwv workweave delete` does, where it used to refuse.

### Fixed: a half-made checkout is offered its repair, not a commit

Where rwv was killed making a member's checkout, the files it had not written yet
read as deleted. `rwv lock`, `rwv land` and others then offered `git commit --all`,
which recorded those deletions, and `rwv land` took them to the target: every file
of the member was gone there, though the commit before still had them. They now name
`rwv doctor --fix`, which finishes the checkout.

### Fixed: finishing a checkout that was cut short keeps what you staged there since

Where a kill stopped rwv while it made a checkout and you then staged a change
there, `rwv doctor --fix` finished the checkout and dropped what was staged, if
the file itself no longer held it: you had deleted it, or put it back as it was.
Nothing said so and no restore point held it. What is staged is now kept in the
restore point the fix names, as an edited file already was, and so it is where
another command finishes such a checkout.

### Fixed: a member's checkout you deleted by hand comes back with what was staged in it

Where a member's folder in a workweave was deleted by hand, `rwv update`, which `rwv
status` names for it, and `rwv doctor --fix` made the checkout anew from its branch. What
had been staged there went without a word, and so did a commit made on no branch and the
work in its submodules, though git still had all of it. The checkout now comes back as it
was: at its commit, on its branch or on none, with what was staged, its submodules, and a
rebase or merge that had stopped. Edits that were not staged went with the folder. Where
the branch moved or was deleted in the meantime and the checkout held more, it comes back
detached at the commit it was on. A `rwv land` into a workweave with such a folder brings
it back too, and stops over that work as it does over work in a folder that is there.

One thing doesn't come back: where git has no log of that checkout, because
`core.logAllRefUpdates` is off or the log expired, and what was staged was exactly an
older commit's content, as a staged `git revert -n` of the last commit is. rwv can't tell
that from a branch that moved on, and makes the checkout at the branch's tip.

### Fixed: `rwv doctor --fix` no longer deletes a workweave whose project folder you deleted

Where `projects/<project>` in a workweave was deleted by hand, `rwv doctor` took it for
a `rwv workweave delete` cut short, though every member stood, and `rwv doctor --fix`
deleted the whole workweave. It refused over edits, untracked files and commits, but a
file git ignores, such as a `.env`, went without a word. Only a workweave that rwv
itself had begun to delete is finished now. For the other, `rwv doctor` says what is
gone (`project-checkout-gone`), and `--fix` brings the folder back, at the commit it was on
and with what was staged there.

### Fixed: a locked checkout whose folder is gone no longer stops other commands

Where a checkout you hold with `git worktree lock` stood on no branch and its folder was
gone, `rwv status`, `rwv lock`, `rwv workweave create` and others failed with `failed to
spawn git`, or said that the project's clone is not a repository and offered `git init`.
They now go on. Where such a record is in the way of the checkout `rwv workweave create`
is to make, it names `git worktree unlock`, and no longer passes on git's own advice to
prune, which drops the record with whatever was staged there.

### Fixed: deleting a workweave whose landing had stopped no longer leaves the landing's claim behind

A landing that stopped in a workweave whose project checkout was then lost is
ended by `rwv workweave delete`, but the claim that landing held on its target
branch stayed. `rwv push`, `rwv switch` and the other verbs that move a branch
then refused, naming a `rwv land --continue` or `rwv abort` to run in the folder
just deleted. The delete now releases that landing's claim, and one killed on the
way releases it when typed again. A claim whose workspace is not there to read is
refused with the line that releases it, as a landing refuses it, and no longer
with a way out into that missing folder.

### Fixed: a link named `.rwv-trash` no longer has a removal empty what it leads to

rwv moves what it removes into a folder `.rwv-trash` beside it, and empties that
folder. Where a link of that name stood there, `rwv workweave delete`, `rwv land
--retire` and `rwv member remove --delete` deleted everything in the folder it led
to, and `rwv doctor --fix` could. The link and that folder are now left as they
are, and what is removed is deleted where it stands.

### Fixed: a file of yours in a `.rwv-trash` folder stays

A removal moves what it removes into a folder `.rwv-trash` beside it and empties that
folder first, and `rwv doctor --fix` empties one a removal was cut short in. A file
somebody had put into such a folder went with it, unnamed: with `rwv doctor --fix`,
with `rwv member remove --delete` in the primary weave, and with `rwv workweave
delete` or `rwv land --retire` in the folder the workweaves are in. Only what a
removal moved there is deleted now, and your file stays, the folder with it. A
workweave that has such a file inside it is not removed over it.

### Fixed: `rwv member remove --delete` over a directory closed to you

A directory of yours in the checkout that its permissions keep you from listing
stopped `rwv member remove --delete` half way: the member was out of `rwv.toml`
and its checkout stayed. The checkout now goes, as it does with `rwv workweave
delete`. Another user's directory that you may not list refuses before anything
changes.

### Fixed: what you left in `projects/` no longer goes with the workweave

`rwv workweave delete` and `rwv land --retire` refuse over what nothing declares
disposable at a workweave's root or beside a member, but a file, a folder or a
clone in `projects/` beside the project went with the workweave without a word. So
did a folder where a `[workweave]` `link` entry's link had stood, and a file at the
root whose name begins with `.rwv`. All of them now refuse
(`unrecognized-root-entries`), and `--discard-unrecognized` lets them go. The
refusal names each entry by its path, such as `projects/notes`, where it named
the folder at the root it is in. A folder with no file in it goes wherever it is, and
the `.DS_Store` file that the Mac's Finder writes no longer refuses anywhere there,
where one at the root or beside a member did.

They are judged a second time after remotes were asked, which can take 20 seconds: a
file you save there meanwhile refuses too, where it went without a word.

### Fixed: `rwv member pin` no longer prints a command that undoes the pin

After a pin to an older commit, `rwv member pin` named `rwv lock --commit` as the next
step, with `--commit` too. That records the checkout's own commit, so it moved the pin
forward again. Without `--commit`, it now prints the `rwv member pin` command that commits
the pin; with it, no next step.

### Fixed: `rwv member remove --delete` over a full clone in a workweave refuses before it writes

Where a full clone stood in a workweave in place of the member's linked checkout,
`rwv member remove --delete` took the member out of `rwv.toml` and then failed,
each time it was typed. It now refuses first, leaves the clone, and prints the
line to type once you have moved the clone out of the workweave.

### Fixed: a full clone in a checkout's place no longer goes with its stashes and tags

Where a full clone stood in a workweave in place of a linked checkout, at a
member's path or at one beside it that no project lists, `rwv workweave delete`
and `rwv land --retire` asked only about commits on its branches and on its
detached HEAD. A stash went with it without a word, and so did a tag on no
branch, and commits whose only remote is a folder that is no longer there. Such a
clone is now asked what a clone inside a checkout is. After
`--discard-uncommitted` its edits need `--discard-unpublished` as well, since a
restore point made in the clone would go with it.

A commit, an edit or a stash made in such a clone while the delete was asking
another repository's remote went as well, where in a linked checkout it stops the
delete. It now stops it there, too.

### Fixed: a submodule's remote that is a folder on this machine is looked at

A submodule nobody worked in went without a word though the folder it was cloned
from had been deleted since, and so did two members' submodules that had only
each other as remote. `rwv workweave delete`, `rwv land --retire` and `rwv member
remove --delete` now look at such a folder as they do for a clone, and refuse.

### Fixed: `rwv member remove --delete` sees a branch its fetch does not look for

Where a member's clone fetches only some branches, as after `git remote
set-branches` or `git clone --single-branch`, a branch fetched by hand stayed
listed after the server had dropped it, and the member was deleted with the only
copy of its commits. The server is now asked what it has, and the removal
refuses.

### Fixed: a tag or a commit a remote has no longer refuses a removal

`rwv member remove --delete` of a clone, and the removal of a checkout with a
submodule, refused over a tag on no branch even where the remote had that very
tag. What a remote names itself now counts as published.

### Fixed: the lines a refused removal prints lead out

Where `rwv workweave delete` or `rwv land --continue` needed two discard flags,
each refusal printed a line with only its own, so that following them led back
to the first refusal. Every line now repeats the flags the run was given, those
of `rwv member remove --delete` too. The `--discard-uncommitted` line of the first
refusal over edits names its project as well, which 0.28.2 left out where the
project was the active one.

### Fixed: `rwv cherry-pick` no longer calls a commit it left out "already here"

With a file in the way of the second commit of a member, such as an untracked file
of the same name, git copies the first and refuses to begin the second. `rwv
cherry-pick` then left that commit out, copied the ones after it, said "its change
is already here", and ended as done. It now stops, and names the commit, the
file in the way and what is copied so far. git cannot go on from there without
leaving the commit out, so `--continue` says the same again. Move the file aside,
run `rwv abort`, and pick again: `abort` keeps the copies in a restore point, and
the stop prints the command that brings back the answer you gave to a conflict.
A commit left out by git's own `cherry-pick --continue` is named at the end.

A `git reset` or `git stash` typed at a conflict makes git forget which commit it
had stopped at, and `rwv cherry-pick --continue` then went on without that one. It
now refuses and names it. Run `rwv abort` and pick again, or leave the commit out on
purpose with the `git cherry-pick --skip` the refusal prints, then `--continue`. At
the last of several commits git forgets the whole stop: `--continue` then ends the
pick without that commit and says `no copy of <commit> was made here`. A file you had
answered stays as you left it, uncommitted.

If an earlier release told you "its change is already here", check that the change
is on the branch before you delete what you picked from.

### Fixed: a commit left out where a sync or landing stopped is named and kept

Where `rwv sync` or `rwv land` stopped at a conflict and you typed `git reset
--hard` or `git rebase --skip` there, `--continue` went on without that commit and
ended as done. It didn't say so, and nothing held the commit any more; with `rwv land
--retire` its branch was gone as well. The operation still goes on without it, as
git's own `rebase --continue` does, but it now keeps the branch as it was in a
restore point that outlives the operation and the workweave. One line for each repo
names the commits left out, the restore point and the command that brings them
back. A commit that changes nothing, or whose change the branch you took in has
already, gets no line. Where the restore point cannot be written, on a full disk
say, the operation stops, and `--continue` ends it once there is room.

If an earlier release did this to you, git may still have the commit. In the
workspace you typed it in, `git reflog` lists it for as long as that workweave
stands. After that, `git fsck --unreachable --no-reflogs` in the primary weave's
clone of the repo lists it until git cleans up, which leaves out what is younger
than two weeks unless you ask otherwise; `git show <commit>` shows you which one
it is, and `git branch <name> <commit>` keeps it.

### Fixed: a landing taken back on its target is named and kept when the next sync leaves it out

You landed a workweave, took the landing back in the primary weave with `git reset`,
the target went on, and so did you in the workweave. The next `rwv sync` then
carried only your newer commits over. The ones you had landed were left out, since
the target had been rewritten without them, and no line said so. After `rwv land`
no branch held them any more. They are still left out, for the same happens where the
target holds them in another form, but `rwv sync` now looks whether it does. For each
repo it names the commits the target has lost, keeps the branch as it was in a
restore point that outlives the operation and the workweave, and prints the command
that brings them back. A commit that was only amended on the target, or rebased,
gets no line. One made into a single commit with others is named, as it can't be
told from a lost one. To find one an earlier release left out, look as in the entry
above.

### Fixed: a pin taken back on one side is no longer moved on silently by the other

Where `main` took a member's pin back and a workweave had moved it on, the newer
commit won: `rwv land`, `rwv sync`, `rwv pull --merge-upstream` and a `git merge` of the
project undid the step back, and at most a count of commits beyond the pin said so. Where
one side had removed the member and the other had moved its pin, the removal won, and
no line named the move.

For a member of role `dependency` or `reference` all four now ask (`pin` `unmerged`):
the line says who took the pin back, from where to where, and the commands beneath it
settle it on either side's commit. `git merge` leaves `rwv.lock` conflicted. Once
answered, the same question does not come again. A removed member is asked about where
the side you take in removed it. Where you removed it, `rwv sync` and `rwv pull
--merge-upstream` keep it removed and go on, and `rwv land` asks about the removal, as
before; `git merge` leaves the conflict either way.

A member you develop, `owned` or `fork`, still lands: its commits are on its branch
whatever the pin says. `rwv land`, `rwv sync` and `rwv pull` now say that the change
comes again, and print the `git revert` that takes it back for good.

Not covered: a pin you move back in a member whose checkout stands on its branch moves
on again at the next `rwv lock`, as before. Undo the change itself with `git revert`.

### Fixed: `rwv abort` takes back all of a `rwv member move` that was killed

A `rwv member move` killed while it wrote its change in a project left the moved entry
in that project's `rwv.toml` and `rwv.lock`, staged there or not, and `rwv abort` said
that everything was back as it was. The next commit in the project then took the change
along, and could drop the member from both projects. The abort now takes the entry and
its pin back out of both files, and in the project the member left puts them back in.
Your own edits in these files stay; one you had staged may be unstaged. Where the move
had already committed in a project, your edits there go to a restore point instead, and
the abort names it and prints the command that brings them back.

### Fixed: `rwv setup claude` never leaves half a settings file

`rwv setup claude`, with and without `--uninstall`, wrote `~/.claude/settings.json` in
place: a kill or a full disk in that moment left part of the file, or none of it. It
now writes a new file beside it and puts that in its place at once, so you have the old
settings or the new ones, whole. The file keeps its permissions, and where
`settings.json` is a link, as to a folder of dotfiles, the link stays and the file it
leads to is the one replaced. That file's folder has to be writable for this.

## 0.28.2

### Upgrade: from 0.28.0 or 0.28.1 to this release

[Upgrade to a new rwv](docs/how-to/upgrade-rwv.md) holds the steps that hold for every release; these are the ones this release adds. `rwv.toml`, `rwv.lock`, the markers, the workweave index, `.rwv-owned-digests` and `refs/rwv/*` keep the form they have in 0.28.1. From 0.28.0, read 0.28.1's Upgrade section first.

1. **pnpm.** Where `pnpm-workspaces` is on, run `rwv doctor --fix` first: it writes and commits `virtualStoreDir: node_modules/.pnpm` into `pnpm-workspace.yaml`, and until it has, `rwv materialize` only reports the drift and pnpm rebuilds as before. A workweave takes the file in with `rwv sync` once it is on its target. Then run `CI=true pnpm install` at the root of the primary and of each workweave that has a `node_modules`, or `pnpm install` at a terminal. pnpm rebuilds the project's and each member's `node_modules` once, removing files you put there by hand. Delete `projects/<project>/projects/<project>/node_modules`, which pnpm wrote in the project repo under 0.28 and nothing uses.
2. **After `rwv sync --target <b>`.** Once this release has taken a branch in that way, a plain `rwv sync` that would replay its commits, and `rwv land`, refuse until `<b>` has landed in your target: run `rwv land` in `<b>`'s workweave first, or `rwv sync --target <b>` again to go on building on it. [Building on another workweave's unlanded branch](docs/how-to/bring-workweave-work-home.md#building-on-another-workweaves-unlanded-branch) has the other ways on. A branch taken in under 0.28 left no record: there both verbs do as they did in 0.28, and `--taken-own` and `--taken-landed` refuse it.
3. **A stopped operation.** This release writes `.rwv-op` in record schema 11 and does not read an earlier one. Finish or abort every stopped operation (`--continue` or `rwv abort`) with the release that began it before you upgrade. Upgraded already? Nothing is lost: every verb run there refuses and changes nothing, so that release can still end it. Without it, `rwv doctor --migrate` prints the `rwv -C <workspace> abort --discard-unreadable-record` line, which moves nothing back and lists what it leaves.

### New: `--taken-own <b>` and `--taken-landed <b>` say what became of a branch you took in

rwv sees only the landings its own verbs make in this weave. Where `<b>` was abandoned, rewritten by git, squashed or rebase-merged on a host, or landed from another machine, say which is true. `--taken-own <b>`, on `rwv sync` and `rwv land`, makes what your branch shares with `<b>` your branch's own work. `rwv sync --taken-landed <b>` takes `<b>` as landed: it carries only your own commits and keeps the tip that held the rest in a restore point the output names (`taken-kept` in the `--json` `reports`). `rwv abort` puts the take back.

### New: `rwv doctor --json` says where a moved branch left its files

A `record-drift` or `working-tree-drift` finding carries `moved`: the commit the
files stand at (`from`), the branch's tip (`to`) and how many commits the tip is
ahead (`ahead`), or `null` where the branch did not move under the checkout.

### Changed: a plain `rwv sync` or `rwv land` refuses while your branch holds another branch's unlanded work

A plain `rwv sync`, which before replayed the commits of a branch you took in with `rwv sync --target <b>`, now refuses while `<b>` has not landed in your target, as `pin` `taken for one run`. `rwv sync --target <b>` takes in another weave branch for one run, and `rwv land --target <b>` lands into one. Neither was recorded, so once `<b>` landed in your target rewritten, by a rebase that resolved conflicts, your next plain `rwv sync` or `rwv land` replayed the old copies as your own and stopped on conflicts in files you had settled. Both are now recorded, with the project clone.

- **After `rwv sync --target <b>`**: until `<b>` lands in your target, a plain `rwv sync` that would replay its commits, and `rwv land`, refuse as `pin` `taken for one run`, listing them. While `<b>` stands they offer landing it first, and the sync offers taking it in again with `rwv sync --target <b>`, merging the target in with `rwv sync --from <T>`, and `--reset-to-target`. Once `<b>` has landed in your target, `rwv sync` carries only your own commits, those beyond what you took in, and so does a later `--target <b>` onto what `<b>` landed.
- **After `rwv land --target <b>`**: once `<b>` has landed in your target, `rwv sync` carries only what you made since, and `rwv land` refuses as `pin` `off lineage` until it has. Until then, and where `<b>` gave the work up before it landed, the work is still yours: a sync replays it and a landing lands it, each saying so, and nothing refuses.

### Changed: a refused `rwv land --target <T>` prints `rwv sync --target <T>`

`rwv land --target <T>` that refuses as `pin` `off lineage` or as `history` `not fast-forward` now prints `rwv sync --target <T>`, which takes in the branch it lands into, where it printed `rwv sync`.

### Fixed: `rwv land` refuses while a member that holds your work has no checkout

With a member's folder deleted from a workweave, `rwv land` landed the project
and exited 0, but not the member's commits: the target's `rwv.lock` could pin a
commit that only the feature's branch held, which nobody else could fetch after
a push. The landing now refuses before it writes anything, naming the member
and `rwv update`, which brings the checkout back on the feature's branch with
its commits; the next `rwv land` lands them. A member the feature holds nothing
of still lands with its checkout absent. The commits themselves were never lost:
the feature's branch kept them, after `rwv land --retire` too.

### Fixed: a landing asks before it changes a member's entry where the histories crossed

Where your workweave and its target had each merged the other's work before,
so that they share more than one merge base, `rwv land` judged what you changed
against only one of those bases. A setting the target had changed and you set
back, such as a member's role, could land on the target with no
`target member changes` refusal and no `--allow-member-change` asked for. rwv
now merges those bases first, by their values, as git does before it merges
the two sides, and judges your changes against that. Where the bases
themselves set an entry differently, any difference you would land there is
asked about. The same base is used for the lock's pins, for the check of a
landing stopped on a conflict, and for the check of an `rwv.toml` that git
merged with no conflict, which with more than one merge base was not checked
at all and now is.

### Fixed: `rwv land` onto a branch a member the feature adds already has

A member only the feature lists, whose declared branch already exists, was landed
by its pin alone: the branch stayed where it was, and the landing then reported
the pin as off it. The landing now moves that branch as it does a listed
member's, by fast-forward or by the target's history, and `rwv abort` puts it
back. A `dependency` or `reference` member whose declared branch does not reach
its pin refuses before anything moves.

### Fixed: a pin put back by name lands for a member the feature adds

`rwv land` recorded a member the feature adds at its checkout even where
`rwv member pin <m> <rev> --commit` had put the pin back behind it, and moved
the member's declared branch to that checkout too. The pin now lands at `<rev>`
where the feature had pinned the checkout's commits before, and the declared
branch fast-forwards to `<rev>`; one that has diverged from it refuses as `pin`
`not on declared branch`. Work the feature never locked is still recorded.

### Changed: `rwv member pin`, `update` and `status` list the commits behind a pin off its declared branch

Where a pin is not on the member's declared branch (`pin` `not on declared branch`), `rwv member pin`, `rwv update` and `rwv status` list the commits the pin holds that the branch lacks, oldest first, and fill them into the `cherry-pick` line they offer, where it printed `<ids>`.

### Fixed: `rwv status` no longer offers to declare the branch a member already has

For a pin off the member's declared branch, `rwv status` offered `rwv member set-branch <member> main` with `main` the branch the member already declares: the line exited 0 and changed nothing. It now leaves the branch for you to name.

### Fixed: `rwv lock --commit`, `update --remote --commit`, `land` and `sync` stop before writing when git has no author

In a home with no git name or email, these verbs wrote what they could and then
stopped half way: a modified `rwv.lock` left behind, a landing parked in its
re-lock, a sync parked in the rebase with a message blaming an interrupted
write. Each now checks, before it writes anything, that git names an author in
every repository it will commit in, and refuses naming those repositories and
the two `git config` commands to set `user.name` and `user.email` there. A run
that has nothing to commit does not refuse. A step that git itself refuses now
shows git's words instead of saying the write was interrupted.

### Changed: a stopped operation an earlier release left says that release can still end it

When an operation an earlier release left stopped meets this one, every verb refuses as `unmigrated` `op-record-schema` and changes nothing. The refusal, and the choice `rwv doctor --migrate` prints, now say first that the release that wrote the record can still end it whole, with `--continue` or `rwv abort`, and that the discard `rwv -C <workspace> abort --discard-unreadable-record` is for where that release cannot be had, since it moves nothing back.

### Fixed: `--continue` keeps a conflict resolution you finished with git while a dependent branch was carried

`rwv sync` and `rwv land` carry along a branch that lands into the one being moved and is checked out nowhere. Where such a run stopped on a conflict and you resolved it and finished the rebase yourself with `git rebase --continue`, the next `--continue` refused with `replay-unrecorded` or "no complete record of its replay", and the commit holding your resolution was left on no branch, where only git's reflog reached it; a following `rwv abort` did not keep it either. `--continue` now takes the commit your own continue made as the carry's result: the dependent branch moves to it and its lock pins it, as it does when you let `--continue` run the rebase on, and the sync goes on. The commit your resolution replaced is left out, as git's own rebase leaves it.

### Fixed: `--continue` no longer says a commit you dropped is "already on" the target

After a stop ended with `git reset --hard` or `git rebase --skip`, `rwv sync --continue` and `rwv land --continue` said the dropped commit was "already on main" (or on the target) without looking. They now say so only where its change is found there, and otherwise name the commit left out, by id and subject, so `git cherry-pick` can bring it back. For a dependent branch carried along, the re-pin line in sync and in a landing's relock says only that the rebase dropped the commit it pinned.

### Fixed: `rwv abort` ends an operation whose rebase was left with `git rebase --quit` where it could not commit

When a rebase `rwv sync` ran stopped because git could not write a commit (a
signer that fails, for example) and the rebase was then left with `git rebase
--quit`, git kept the pick it was making as a cherry-pick in progress. `rwv
abort` refused it as a cherry-pick the operation had not started, `rwv sync
--continue` refused without naming a way out, and nothing ended the
operation. `rwv abort` now cancels that pick as the rebase's own and puts
everything back, and the refusal of `--continue` names `rwv abort`.

### Fixed: `rwv abort` ends a landing stopped where you had moved a file

Where a landing stopped after it moved its target, and you had renamed or
moved a file there with `git mv` (`rwv.lock` moved aside, for one),
`rwv abort` failed with git's "Entry 'rwv.lock' would be overwritten by
merge", the operation stood, and `rwv land --continue` refused on your edit,
so nothing ended it. `rwv abort` now keeps that edit in the checkout's
`aborted-working-copy` restore point and puts the checkout back, ending the
operation. Wherever abort keeps a working copy's edits, it now also prints the
`rwv restore-point restore` command that brings them back.

### Changed: `rwv abort` names each removed checkout it does not make again

An aborted operation makes again the checkouts it had removed. One it cannot, such as a linked checkout no manifest names that a stopped `land --retire` removed, is now named, with the restore points holding what it held. `rwv abort` ends with "every repo the operation moved is back as it was", where it said "everything the operation moved".

### Fixed: `rwv abort` and `--continue` refuse while another process still runs the operation

`rwv abort` beside a running `rwv land` or `rwv sync` said it had put everything
back, and the running verb then went on and finished. A second `--continue`
drove the same operation twice. Both now refuse while the verb runs, naming it,
the workspace, and the process and host that hold it; a verb that was killed
holds nothing, so `rwv abort` still ends what it left.

### Fixed: a stopped operation whose project checkout was deleted can be ended

When the project's checkout directory of a workweave was deleted while
`rwv land` or `rwv sync` stood stopped, `rwv abort` refused and nothing else
ended the operation. `rwv workweave delete <name>` now deletes that workweave
and the operation with it, and `rwv abort`'s refusal names that command. After a stopped `rwv land`, the next landing into that branch waits, then refuses as `claim-owner-unreachable`, and prints the `rwv doctor --fix --forget-gone-workspace <dir>` line that releases the landing's claim. In the primary weave, where there is no workweave to delete, `rwv abort`'s refusal names the `git clone` that puts the project's repo back at `projects/<project>`, and `rwv abort` then ends the operation; rwv holds no URL for that repo, so the line leaves it for you. A member stopped in its own rebase still
refuses the delete until that rebase is ended.

### Fixed: `--keep working` at an `rwv.toml` stop takes the file as it stands

`rwv cherry-pick --continue --keep working` rewrote `rwv.toml` after taking it,
losing an edit made by hand at the stop. It now commits the file exactly as it
stands in the working copy and leaves it alone. At every `rwv.toml` stop (sync,
land, pull, cherry-pick), `--keep working` refuses, naming the line, when the
file does not parse, and changes nothing.

### Fixed: `rwv cherry-pick --continue` keeps what you wrote into `rwv.toml` at the stop

A cherry-pick stopped on a conflict in `rwv.toml`. You resolved it to your
branch's side, added a comment, marked it resolved and continued: rwv said
"ported" and put your branch's old file back, so the comment was in no commit
and no file. The same happened to any edit of `rwv.toml` made while the
cherry-pick was stopped on another project file. The continue now commits the
`rwv.toml` you marked resolved, sets only what a cherry-pick never ports, the
member entries and `history`, back to your branch's, reporting each one you
changed by hand as `not-ported` with the verb that makes the change, and leaves
every other line as you wrote it. A member you added by hand is taken out with
the comments in and above its entry. Whenever it sets something of yours back,
the `rwv.toml` you resolved is first kept in a restore point, and the output
prints the line that shows it. As with every other file, an edit you saved after `git
add`, or never added, is not in the commit and stays in the file; `--continue`
used to write over it or commit it.

### Fixed: a refused `rwv sync --continue` no longer leaves the project checkout on a replayed lock

When a stack of three or more branches stopped on a conflict in a member, the
rebase was ended with `git rebase --abort`, and `rwv sync --continue` then
refused with `replay-unrecorded`, the project checkout was left detached on a
replayed commit whose `rwv.lock` pinned a member commit no branch reaches. The
refusal is now made before the project checkout is touched, so it stays on its
branch; `rwv abort` ends the operation as the refusal says.

### Fixed: a workweave removal stopped by a change made meanwhile can go on

Where a checkout changed after `rwv land --retire` had judged it, its removal
refused and the change was kept, but the project's checkout was removed all the
same, and `rwv land --continue` then failed for want of it. The project's
checkout now stays while a member's does. `rwv land --retire` and `rwv workweave
delete` name the checkout that changed and the command that goes on.

### Fixed: a printed line that deletes names the project it means

`rwv workweave delete feat --project p` that refused or stopped printed `rwv
workweave delete feat` as the way on. With another project active that has a
`feat` too, that line deleted the other project's workweave. Every `rwv
workweave delete` line now carries `--project`. The other lines that delete,
discard or reset (`rwv member remove`, `rwv branch delete`, `--discard-*`,
`--reset-to-*`, the `rwv doctor --fix --drop-*` consents) carry it when you ran
the verb with `--project` for a project that is not the active one, and carry
`-C` when you ran it with `-C` or `-w` from another workspace.

### Changed: `rwv workweave delete` names how to end a member's stopped rebase

Where a member of the workweave stood stopped in a rebase, merge,
cherry-pick or revert, `rwv workweave delete` refused with only `git status`
to run there. It now also prints the command that abandons that operation in
that member (`git -C <member> rebase --abort`, for a rebase) and the one that
finishes it (`git -C <member> rebase --continue`), each followed by running
the same `rwv workweave delete` again.

### Fixed: `rwv land --retire` and checkouts beside the members

- The refusal over a checkout no manifest names printed `--discard-unlanded`,
  which `rwv land` did not accept. `rwv land --continue` now takes it.
- With that consent, a linked checkout of a member clone stopped the retire with
  an internal error. It is now removed, what it held kept as a restore point.
- A clone of its own that no manifest names, on no branch and holding commits
  nothing else has, is refused whatever is passed: a restore point there would go
  with it.
- A retire stopped by an untracked file says what clears it: generated output
  goes in that repo's `.gitignore`, and work to keep is committed.

### Changed: a removal no longer refuses over drift alone

Drift is content the branch already has in a commit: its branch moved without
the checkout's files. A submodule's checkout, or one no manifest lists, that
holds only drift no longer refuses `rwv workweave delete`, `rwv land --retire`
or `rwv member remove --delete` as `edits dirty`. One that holds edits beside
drift is offered the set-aside, since a commit there would record the move's
reverse. `rwv branch create` and the verbs that align members no longer refuse
a member for its alignment on the run that refreshed its drift, where running
the same command again went ahead.

### Fixed: a branch moved by `git update-ref` in its own checkout reads as drift

`git update-ref` of a checked-out branch, run in that checkout, moves the branch
and writes no file, and git records the move in the checkout's own HEAD log
with no message. rwv read that entry as the checkout's own move, so the files
left at the old commit counted as edits: `rwv status` showed the move's reverse
as marked for commit, and committing it would have undone the move. rwv now
reads an entry with no message that moves from a commit as a move that left the
files behind, as it reads a move made from another worktree: status, the verbs
that judge edits, and `rwv doctor --fix` refresh it, and `rwv doctor` reports
it `record-drift` and `working-tree-drift` `safe-to-fix`, naming the commit the
files stand at, the branch's tip and how far ahead the tip is. A
`git symbolic-ref HEAD` with no `-m` reads the same way. Refresh and refusal
lines say the branch moved "without its files" where they said "outside this
checkout".

### Fixed: a checkout whose status cannot be read is no longer taken for dirty or for clean

`rwv land` over a checkout it could not read (a clone marked bare, an index
that does not load) refused it as `edits dirty` and offered commit and stash
commands that fail there. It now refuses with the cause of the failed read, as
`rwv lock` does, and names `rwv doctor --fix` for a clone marked bare. `rwv
land --retire` and `rwv workweave delete` do the same for such a checkout in
the workweave, and `rwv doctor` reports a copied workweave it cannot read as
unread rather than listing it among changed paths.

Other verbs took a checkout whose status they could not read for a clean one.
Each now names the cause of the failed read instead:

- `rwv member remove --delete` read the clone once more just before deleting it,
  and deleted it, edits made meanwhile included, where that second read failed.
  It now refuses `unreadable-status` and deletes nothing.
- `rwv update --remote` with `--reset-to-upstream` or `--merge-upstream` began
  its operation, then failed and left it for an `rwv abort` that failed too. It
  now refuses before it begins one.
- `rwv status` called a member it could not read `edits drift left in place` and
  offered a `git stash push` that fails there. It now lists the member as unread
  (`member-edits` under `unread` in `--json`) and exits 3. `rwv doctor` offers no
  set-aside there either, and reports a project repo it cannot read.
- `rwv doctor --fix` and `rwv materialize` rewrote generated files in a project
  repo they could not read. They now write nothing there.
- `rwv workweave create` names a checkout of the parent it could not read among
  what the new workweave may not carry, and `rwv abort
  --discard-unreadable-record` one it could not say is left mid-operation.

### Fixed: a clone marked bare that holds a working tree is named, and mended

A member clone whose git config says `core.bare = true` while it holds a working
tree failed every verb with git's own error. Verbs now name the clone, `rwv
status` shows the member as `no-working-copy`, and `rwv doctor` reports it as
`marked-bare`, which `--fix` mends.

### Fixed: pnpm no longer rebuilds `node_modules` at every `rwv materialize`

With pnpm 10.34 the `lockfileDir:` that `rwv` writes into `pnpm-workspace.yaml`
made pnpm rebuild all of `node_modules` at every run, and, without a terminal
and without `CI=true`, refuse with `ERR_PNPM_ABORTED_REMOVE_MODULES_DIR_NO_TTY`.
`rwv` now writes `virtualStoreDir: node_modules/.pnpm` beside it, where the file sets none, so a second `rwv materialize` with nothing changed leaves `node_modules` alone and runs without a terminal. A `virtualStoreDir:` of your own is kept, never reported as drift, and not removed on deactivation. `rwv doctor` reports a file without one as drift, and `rwv doctor --fix` writes it. A `node_modules` built before is rebuilt once, which also removes files you put by hand in the project's or a member's `node_modules`: see the Upgrade section.

### Fixed: an install hook refuses a member list that names a member whose checkout or manifest is gone

With a member's checkout deleted, or only its `package.json` or `pyproject.toml`,
`rwv materialize` and `rwv activate` ran `npm`, `pnpm` or `uv` over a workspace
list that still named it. The tool dropped the member from its lock and rwv said
done, warning only about drift in the workspace file. The hook now checks first:
where a listed member's checkout or manifest is missing it does not run the
tool, leaves every file as it was, and fails like any failed install hook,
naming the member and the way on (`rwv update` for a missing checkout; restore
the manifest, or `rwv member remove` the member, for a missing manifest). A hook
turned off with `install = false` is unaffected.

Bring the member back before you run `rwv doctor --fix`: that rewrites the workspace list without it.

### Fixed: a tag the remote moved no longer fails `rwv fetch`

A member whose upstream moved a tag made every later `rwv fetch` fail, and with
it `rwv push`. The moved tag is now taken and reported, or kept where a lock pins
the commit the repo holds it at; `--json` lists both under `moved_tags`. A remote
that could not be fetched is reported with all of git's lines, not only its
first, which named the URL and not the cause.

### Fixed: `rwv update --remote --json` reports commit ids for a tagged commit

`old_sha` and `new_sha` carried the tag's name where a tag named the commit, so a
member already at the tip read as `updated`.

### Fixed: `rwv setup claude --uninstall` removes only the hooks rwv installs

It removed any hook whose command contained one of rwv's, such as a hand-written
`rwv prime --no-suppress`. It now removes an entry only where the whole command
and its event are ones the install writes.

### Faster: `rwv doctor --all` in a weave with many tracked files

`rwv doctor --all` asked git for the attributes of every tracked file in every member of every workspace, which doctor never used. It no longer does. `rwv explain doctor` now says what doctor reads of a file, and how to have git see an edit that kept a file's size and timestamps.

### Faster: rwv on a Mac whose `git` is Apple's `/usr/bin/git`

On a Mac with Apple's command line tools, `/usr/bin/git` is a stand-in that
looks up the developer tools every time it starts, then runs the real git.
rwv starts git dozens of times in one command, so most of the wait was that
lookup. rwv now asks `/usr/bin/git` once for where the real git is (`git
--exec-path`) and starts that git directly: `rwv status` in a weave of six
members takes about a third of the time it did. A git found before
`/usr/bin/git` on your `PATH`, such as Homebrew's or a script or link of your
own, is used exactly as before, and where the real git cannot be found rwv
uses `/usr/bin/git` as it always did. Hooks git runs for rwv no longer see
the `SDKROOT`, `CPATH`, `LIBRARY_PATH` and `MANPATH` the stand-in sets; Apple's
own tools a hook calls, such as `cc` and `make`, set them for themselves.

### Changed: `rwv --version` from a `cargo build` in a checkout names no commit

A binary built with `cargo build` or `cargo install --path` inside a checkout
of the repository prints `rwv <version> (checkout build, no commit recorded;
build with RWV_DESCRIBE=on to record it)`: the repository's `.cargo/config.toml`
sets `RWV_DESCRIBE = "off"`, so a new commit no longer rebuilds the whole crate.
`RWV_DESCRIBE=on cargo install --path .` names the commit. Release binaries and `cargo install --git` name it as before,
and the release workflow refuses to publish an archive whose `rwv --version`
does not end in the release tag.

## 0.28.1

### Fixed: `rwv doctor --fix --all` in a workweave repaired the primary

Run in a workweave, `--all` reads the weave from the primary, and with `--fix`
it also repaired there: it regenerated the primary's integration content and
surfacing and left the workweave's own findings unrepaired, though `--fix`
repairs only the workspace doctor runs in. It now refuses in a workweave before
writing anything, naming `rwv doctor --fix` for the workweave, `rwv doctor
--all` for the whole weave's report, and the `rwv -C <primary> doctor --fix
--all` line for the primary.

### Changed: a checkout's interrupted-write marker records when its process group's leader started

The marker an interrupted rwv leaves in a checkout's private directory
(`rwv-marker`) now carries `group_born`, so a process-group number the system
has reused is no longer read as a write still running, and it keeps naming its
group until the call's next marker write. This release reads a marker 0.28.0
left, which has no `group_born`, and judges its group by the number alone, as
0.28.0 did. There is no `--migrate` step: the marker lives for one call.

### Fixed: a weave move carried a project's paths by the wrong root

The workspace state a project keeps remembers the weave's root, and for a
project repo that holds a `projects/` directory of its own it recorded the
project itself, so `rwv doctor --fix` after a move carried paths from the wrong
root. The root is now searched from above the project.

### Fixed: `rwv status` in a moved weave prints the primary's record

The existing-branch check no longer opens a workweave whose links the move
broke when every branch it is asked about is a ref, so `rwv status` in the moved
weave prints the primary's record where it printed a records failure.

### Changed: a dependent refusal offers a way out that runs where you are

A `rwv sync` taking in a branch other than its record's target (`--target <T>`)
offers `rwv sync --from <T>` beside each dependent refusal it raises: a merge
rewrites nothing, so no dependent is left behind. A dependent checked out
nowhere is offered opening it (`rwv workweave create <name> --branch
<branch>`) by the `target dependents` refusal, and a
branch or workweave delete offers recording it as landing into the deleted
branch's target. A dependent this clone knows only from another machine's copy
is offered landing there, not opening or retargeting here.

### Changed: wording

`rwv land` names "the target's lock" where it keeps a member the target does not
pin (it said "the source's"). A lock or manifest that is not UTF-8 is reported
as `rwv.lock at <id> is not UTF-8` or `rwv.toml at <id> is not UTF-8`, and a
project whose branches' locks cannot be read as `projects/<p>: could not read
its branches' locks`. `rwv cherry-pick` stops naming a Rust expression in its
text-merge line and says `the VCS's text merge`. The tables `rwv prime` prints
name `land`, `log` and `abort`, the rule a `sync` lands into, `sync --recurse`,
`cherry-pick REV`, the `doctor` flags and `land --retire`.

### Changed: `rwv status`, `lock`, `doctor` and `update --remote` read tag names from the view they hold

A name shown for a commit comes from the tags the verb already listed, which
spares one `git for-each-ref` per member. A fetch that prunes tags names each
tag it wrote or pruned, so the names stay current through it.

### Upgrade: from 0.28.0 to this release

[Upgrade to a new rwv](docs/how-to/upgrade-rwv.md) holds the steps that hold for every release; these are the two things this release writes differently.

- `rwv-marker`: this release writes `group_born` into the marker an interrupted call leaves in a checkout's private directory; 0.28.0 refuses a marker that carries it, as unreadable. Finish or abort an interrupted call with the release that began it (`--continue` or `rwv abort`) before installing the other. A marker 0.28.0 wrote is read by this release unchanged.
- The workspace state's remembered weave root: for a project repo holding a `projects/` directory it was the project itself, and is now the weave. The state is rewritten by the next verb that stores it, `rwv update` among them. Until then a move still carries paths by the old root, so run `rwv update` before moving a weave that holds such a project.

## 0.28.0

### Breaking: `rwv doctor --all` reports every workspace's integration findings

From the primary, `--all` reported a workweave's checkout drift but not its
integration findings (`managed-file-drift`, `derived-state-stale`, surfacing),
so the upgrade guide said to run it in every workweave. It now reports the
integration findings of the primary and of every workweave, each led by where it
is (`primary:` or `<project>--<name>:`), from wherever it runs; `--fix` still
repairs only the workspace it runs in. Each printed remedy is addressed to the
workspace it acts on, rwv's own findings and the integrations' alike: a finding
about another workspace prints `rwv -C <workspace> …` (`doctor --fix`,
`materialize`, `update`), so the line runs as printed from where doctor was
typed and clears the finding there. Each `rwv doctor` line printed for a
repair run where doctor ran carries `--all`, so it reaches a finding in another
project's workweave instead of scoping to the active project. `rwv workweave
create` names the new workweave the same way in its warning for a file it could
not generate. The upgrade guide's step 5 is one run.
`rwv doctor --all` is the whole weave wherever it runs: in a workweave it now
resolves from the primary and loads every project, and `orphaned-clone` is
judged per workweave, a workweave's stray clone against that workweave's own
project, and carries a `workweave` field in `--json`. The clone that keeps a
project's workweave index is also opened once per run instead of once per
workweave read.

### Fixed: `rwv member remove --delete` refused a workweave's stray clone

`rwv doctor` run in a workweave reports a standalone clone it holds at a path no
project lists as `orphaned-clone`, printing `rwv member remove <path>
--delete`. That line refused the clone as `inverted clone topology`. It now
removes it, refusing while the clone holds what no remote has;
`--discard-unpublished` removes it past that. A sync or landing that removes a
repo the manifest drops, `rwv workweave delete` and `rwv land --retire` still
refuse such a clone.

### Fixed: `rwv sync` and `rwv cherry-pick` discarded an uncommitted edit to a `static-files` source

From 0.26.0 through 0.27.2, `rwv sync` and `rwv cherry-pick` discarded an
uncommitted edit to a tracked file in the project repo that a `static-files`
entry surfaces at the weave root, whenever the verb moved the project branch,
including a fast-forward that did not touch the file. Nothing refused, no
restore point was kept, and the edit was lost. Writing the edit through the
weave-root link or in `projects/<project>/` made no difference. `rwv land`
refused as `edits` `dirty`, as it does now.

Both verbs set aside the uncommitted version of a file an integration writes,
so that the regeneration after the move can rewrite it. They took every file
an integration surfaces for one it writes, and a `static-files` source is a
file the operator writes. Such a source is now judged like any other tracked
file in the project repo: the verb refuses as `edits` `dirty` and names it, and
the edit stays where it is.

An uncommitted version of a file an integration does write, such as the
operator's own lines in a `Cargo.toml` that rwv manages a region of, is still
set aside and regenerated. The verb now keeps the checkout as a restore point
first and names it on a line of its own, so `rwv restore-point show` and
`restore` bring the version back.

Up to 0.27.2, an authoring verb (`rwv member set-role`, `member add` and the
other verbs that regenerate and commit the project repo) also committed an
uncommitted edit to a `static-files` source along with its own change. That
edit is now left uncommitted, like every other edit the verb did not make. A
file `rwv integration set static-files files` newly lists is still committed
with the setting, as the file the verb was asked to surface.

### Breaking: `rwv doctor` reads the part of the weave its scope names

A bare `rwv doctor` in a workweave read the primary, every sibling workweave and
every other project's checkouts, then dropped from the report what was out of
scope: it cost what `--all` cost, in a weave where one other project held twenty
workweaves, thirty-seven seconds of `git status`. What a run reads now follows
its scope. A bare run in a workweave reads that workweave's checkouts of the
active project; in the primary, the primary's, and of each workweave of the
active project only what the primary records of it (its registry entry, its
marker, its operation record), never the contents of its checkouts; `--all`
reads the weave. A run still reads the weave where a
finding is judged against it: the history and pins other projects record for a
member the project lists, the operation records that decide whether a starting
state is orphaned, and the workweave registry of the project.

Two findings change what they cover. `unmigrated` was reported for every site in
the weave whatever the scope; it is now reported for the sites in what the run
reads, as every other finding is, and `rwv doctor --migrate` still migrates the
weave. A bare run in a workweave no longer reports a sibling workweave's
findings or the primary's, and a bare run in the primary no longer reports
what a workweave's checkouts hold (its edits, alignment, permissions and clone
topology): a run in that workweave, or `--all`, reports them.

### Breaking: a rebase of a branch leaves the dependents checked out in workspaces, and retargeting refuses where it would strand one

A linear `rwv sync` or `rwv land` refused while a branch landing into the one
it rewrote was checked out in another workspace, and the refusal offered `rwv
branch set-mode <dep> feature --target <T>` beside landing it first. Moving the
record moves no commit: the dependent kept the old copies of the rewritten
commits, and its later landing replayed them.

- A dependent checked out in a workspace that records what it took in is now
  left where it stands, clean or dirty, and reported, with the count of
  commits it holds of its own. Its next `rwv sync` moves it onto the new tip,
  replaying only what it holds beyond what it took in; its `rwv land` before
  that refuses as `pin` `off lineage`, offering `rwv sync`. A dependent
  checked out nowhere and holding nothing of its own is carried along even
  where it lacks the branch's tip.
- `rwv branch set-mode <W> feature --target <T'>` and `rwv branch set-mode
  <W> declared` refuse as `target` `holds unlanded work` where `<W>` holds
  commits of the feature it lands into that the feature has not landed and
  `<T'>` lacks, offering to land `<W>` first, and, once `<W>` has landed, to
  retire it with `rwv land --retire`.
- No `target` dependents state offers `rwv branch set-mode` any more, and
  `protected` `declared`, met by a carry, offers landing or opening the
  dependent instead of declaring it. Each dependents refusal prints what a
  rewrite would leave the dependent built on, and whether it holds work of its
  own there, and its choices are addressed to the dependent's workspace.
- `rwv land --retire` no longer refuses dependents: once the feature has
  landed, each branch landing into it is recorded as landing into the
  feature's target, and reported; its workspace reports `target` `record
  changed` once, which `rwv update` there accepts, printing the change once
  and saying it accepted it. The refusal offers no
  restore of the old record, whose target the retire removed, and a left
  dependent's line names only its own `rwv sync` there.
- A workspace records what its project branch took in as well as its members,
  and a landing records what the source then holds. `rwv workweave create
  --branch <existing>` records nothing: an opened branch's own work may lie
  below its tip, so a rebase of its target refuses for it as `target`
  `dependent checked out elsewhere` until a `rwv sync` there records it. That
  sync records what the branch holds of its target even where it has nothing
  to take in, so the refusal's first choice, the dependent's own `rwv sync`,
  clears it.

- `rwv sync --target <X>` for one run takes `X` into the members too, each
  member taking in its receiving branch as `X`'s mode names it, as `rwv land
  --target <X>` lands into them. It took in `X`'s project branch alone, its
  members still taking in the recorded target, so the lock and the members
  disagreed on what was taken in.
- What a workspace records it took in is only what it took from the branch
  its record lands it into: `rwv sync --target <X>` and `rwv land --target
  <X>`, for one run, record nothing, as `rwv sync --from` records nothing.
- `rwv sync` refuses to take in a branch while another workspace that has it
  checked out stands in an operation (`op-in-progress`), naming that
  operation's `--continue` and `rwv abort`: until it ends, the branch is part
  rewritten.
- `rwv branch set-mode <W> declared` refuses as `target` `dependents` where a
  branch landing into `<W>` holds commits of `<W>` that `<W>`'s own target
  lacks.
- `rwv workweave delete` keeps, in the primary, what the deleted workweave
  recorded its branch took in, and `rwv workweave create --branch <W>` takes
  it, so a reopened dependent is judged as the deleted one was.

A script that ran the printed `branch set-mode` to clear a dependents refusal
gets the refusal again from `set-mode` where it would strand the dependent.

### New: `rwv sync --recurse`

Takes the target into this workspace as `rwv sync` does, then each workspace
whose branch lands into this one, depth first, a branch before those landing
into it, each as that workspace's own sync. Before anything moves it prints
each workspace that would refuse whatever it takes in (an operation standing
there, uncommitted edits), with the branches beneath it it skips; a workspace
that refuses or stops has the branches beneath it skipped and the rest go on;
it ends with exit status 3 listing what did not complete. A workspace where an
operation stands is named with that operation's own `--continue` and `rwv
abort`. A branch checked out nowhere is judged against its parent's tip as the
run leaves it, so one the parent's sync left behind is listed and the run
exits 3. A stop is continued or aborted in the workspace it stopped in. `rwv
explain sync` documents it. Refused with `--from`, `--target`,
`--history`, `--reset-to-target`, `--continue`, `--keep`, `--take-as-finished`
and `--json`.

### Breaking: the `provenance` sub-kind `origin-url-mismatch` is `remote-url-mismatch`

The finding fires when none of a clone's remotes names the remote the
manifest's `url` does, so its token no longer names one remote. A script that
branches on the `sub_kind` key of a `provenance` finding in `rwv doctor --json`,
or on the `rwv explain doctor` entry, reads `remote-url-mismatch`; the old
token is not emitted. [Upgrade to a new
rwv](#upgrade-tokens-a-machine-consumer-reads-under-new-names) lists it.

### Breaking: per-instance `rwv doctor --fix` consents name the instance they are for

`--abandon-lost-pins`, `--merge-edited-drift`, `--set-aside-edited-drift`,
`--take-files-as-edits`, `--release-unreachable-claims` and
`--release-unreadable-claims` each stand for a
judgment about one checkout or one holder (are the pinned commits really gone,
are the differences the branch's move reversed, does that host's process still
run), and each applied that judgment to every instance a run found. Each now
takes its instance as a repeatable value and has no bare form; a bare flag is
refused for want of its value, and a value naming no instance the run reports
refuses, naming it.

| Flag | Value | Spelled |
|---|---|---|
| `--abandon-lost-pins` | the checkout | `--abandon-lost-pins <checkout>` |
| `--merge-edited-drift` | the checkout | `--merge-edited-drift <checkout>` |
| `--set-aside-edited-drift` | the checkout | `--set-aside-edited-drift <checkout>` |
| `--take-files-as-edits` | the checkout | `--take-files-as-edits <checkout>` |
| `--release-unreachable-claims` | the claim file, or the checkout of a `checkout-busy` `other-host` | `--release-unreachable-claims <path>` |
| `--release-unreadable-claims` | the claim or takeover guard file | `--release-unreadable-claims <path>` |

A value naming a checkout already in the state its flag produces (a checkout already relinked, recorded, resolved, or whose hold is released) succeeds with `<path>: already <state>; nothing to do`, so a run killed part way is finished by running the same command again; a value naming nothing the run covers refuses. A released claim file leaves no trace, so `--release-unreadable-claims`, `--release-unreadable-claims-on` and a claim-file value of `--release-unreachable-claims` keep the refusal.

`--release-unreadable-claims-on <TARGET>` stays: it names one target's claim
and guards, the line a landing's refusal prints.

Each finding prints the line with its instance filled in, so the line it
prints is the line to run. A checkout named by both `--merge-edited-drift` and
`--set-aside-edited-drift` refuses. Where a script ran one flag for every
instance, run `rwv doctor` and take the lines it prints.

### Breaking: `rwv push` contacts only the repos it publishes to

`rwv push` and `rwv push --dry-run` judge each repo on the refs as last fetched
and fetch only the repos they would publish to or refuse, the project repo
among them when its branch or record has something to publish. A member whose
branch holds nothing its push branch lacks is not contacted, so the number of
remotes a push touches follows what it publishes and not the size of the weave.
What a remote did to such a branch since the last fetch (deleted it, moved it
ahead) is reported by `push` once `rwv fetch` has seen it, not before.
A repo that is contacted is judged again on what was fetched, so a branch
another machine pushed to first is still refused (`push-branch` `diverged`) and
never overwritten, and a push to a remote that moved since is rejected by the
remote. A pin the project branch's lock holds that no remote-tracking branch
reaches fetches its member before the project branch is withheld. Each member
whose pin the pushed lock changes from the published lock (for a feature not
yet published, from its target's) is fetched before that pin is judged, so a
lock pinning a commit no remote holds is withheld even where a stale
remote-tracking branch still reaches it; a first publish of a project's lock
fetches every pinned member.

### Breaking: work follows what changed, not the weave's size

`rwv workweave delete` and `rwv land --retire` no longer write two unreferenced
commit objects into each member's store for a checkout that holds nothing to
keep; a member with edits, conflicts, staged changes or unreached commits still
gets its restore point. A `switch` that finds a member already detached at the
commit it is asked to detach at, or already on the branch it is asked to switch
to at that branch's tip, leaves its HEAD, index and reflog as they are. An
`rwv update` that moves nothing in a member no longer settles its permission
bits again: a `reference` member's file made writable by hand stays writable,
reported by `rwv doctor` as `member-permissions` until `rwv
doctor --fix` settles it.

### Breaking: `rwv sync` contacts no remote

`rwv sync` fetched every repo before it judged or took in anything. It now
reads the target, each branch it moves and their upstreams as last fetched, as
the VCS's own merge or rebase of a local branch does, so work a teammate pushed
comes in by `rwv fetch` or `rwv pull` first. A branch the sync moves while a
remote holds commits it lacks is caught by `rwv push`, which refuses a branch
behind or diverged from its push branch. A target pin this clone lacks refuses
as `pin` `unreachable`, offering `rwv fetch`, and a history pin it lacks is
reported as `history pin absent`, as `rwv land` reports it. A remote that does
not answer no longer refuses the run (`partial-run-aborted`). `-j` sets how
many members are aligned in parallel once the take-in is done. A script that
ran `rwv sync` to take in pushed work runs `rwv fetch` first.

### Upgrade: from 0.27.x to this release

[Upgrade to a new rwv](docs/how-to/upgrade-rwv.md) holds the steps that hold for every release; these are the ones this release adds for a weave 0.27.0, 0.27.1 or 0.27.2 made.

1. On the 0.27 binary, run `rwv doctor` in every workspace. Where it reports `lock-pinned-by-name`, run `rwv lock --commit` there with 0.27: it records the commit id each name points at and keeps every pin. A lock still pinned by name refuses under this release as `unmigrated` / `below-floor`; installing 0.27.2 and running the line the refusal prints is the same bridge after the fact. Finish or end every operation in progress (`--continue` or `rwv abort`).
2. Install this release, and run `rwv doctor --migrate` from anywhere in the weave. An operation 0.27 left stopped is `op-record-schema`: its record is in schema 9, and its `.rwv-op-lease` carries no schema, where this release writes record schema 10 and lease schema 1, so the run prints `rwv -C <workspace> abort --discard-unreadable-record`, which moves nothing back and lists what it leaves. A `[workweave]` `discard-unrecognized` key 0.27.1 wrote is removed (`discard-unrecognized`).
3. A workspace 0.27.2 or an earlier release made records nothing its project branch took in. At its parent's first rebase under this release it refuses as `target` `dependent checked out elsewhere`, as that release did. Run `rwv sync` in the dependent's workspace once (the refusal prints it, addressed with `-C`): it records what the branch took in, and the parent's rebase then leaves the dependent where it stands.

### Upgrade: from 0.26.x to this release

[Upgrade to a new rwv](docs/how-to/upgrade-rwv.md) holds the steps that hold for every release; these are the ones this release adds for a weave 0.26.0 or 0.26.1 made, beside steps 1 (a lock pinned by name) and 3 (a dependent's first sync) of the 0.27.x steps above.

1. On the 0.26 binary, finish or end every operation in progress (`--continue` or `rwv abort`), and finish each checkout `rwv doctor --all` reports `set back` with the line its finding prints. This release reads such a checkout as one on no branch with its edits as plain edits, so nothing in it says which branch it left or that a merge is unfinished.
2. Install this release, and run `rwv doctor --migrate` from anywhere in the weave. A 0.26 weave holds two things to migrate: the record of the generated files each project accepted (`.rwv-owned-digests`, `digests-format`), which is rewritten in place with every digest kept, so no generated file is read as edited that was not; and the trunk's missing `history` (`history-unset`), a choice only you can give. The run prints one `[choice]` line per branch that other branches land into, with the `branch set-history <linear|merge|ff-only>` line to run for it. Run each, giving the value, then `rwv doctor --migrate` again, until it reports nothing to migrate. An operation 0.26.1 left stopped is `op-record-schema`: its record is in schema 8 and this release writes schema 10, so the run prints `rwv -C <workspace> abort --discard-unreadable-record`, which moves nothing back and lists what it leaves.
3. Run `rwv doctor --all` once, from anywhere in the weave, and the lines it prints: each is addressed to the workspace it repairs. A weave 0.26.1 made typically leaves `rwv update` for each workspace that never recorded what it aligns its members for (`rwv status` lists it as `project unaligned`), `rwv materialize` for a generated file whose inputs moved (`derived-state-stale`), and `rwv doctor --fix` for a project that was not active when the migration rewrote its files (`managed-file-drift`).

### Upgrade: from 0.25.x to this release

Steps 1 and 3 are the 0.26 steps above, with the 0.27.x steps 1 and 3 they point to. In step 2, `rwv doctor --migrate` migrates everything 0.25 wrote that this release reads, in one run and in the order its arms depend on each other:

- `marker-name`: every `.rwv-workweave` marker written with no `name` takes the name the project's workweave index records for its directory, wherever the directory is and nested workweaves included. A marker no index names is `[withheld]` with the `rwv -C <parent> workweave create <name> --project <project> --dir <workweave>` line that adopts it, addressed to the parent the marker records, and `rwv doctor --migrate` fails until that line has run; plain `rwv doctor` reports the marker as `unreadable-marker` with the same line.
- `index-path`: the workweave index at `projects/<project>/.rwv-workweave-index` is written into the project clone, with the container it recorded as the basedir, and the old file is removed. A committed old file leaves its deletion for you to commit.
- `member-keys`: `version` is renamed `branch`, `submodules = "skip"` is `recurse-submodules = false`, and `submodules = "local"` is dropped, in every checkout's `rwv.toml`, one commit holding only that. A landing's merge base that still names the old keys is read through the same rename and never rewritten.
- `discard-unrecognized`: a `[workweave]` `discard-unrecognized` key (0.27.1) is removed.
- `lock-driver`: the `rwv-ours` merge driver is replaced by `rwv-lock`, in the checked-out commit's `.gitattributes` and in the clone's config.
- `digests-format`, `op-record-schema`, `branch-records` and `history-unset`: as above, with `branch-records` recording the primary's branch `declared` and each workweave's branch a feature onto the branch its parent workspace stands on, and `starting-state-refs` keeping, as a restore point, each commit no branch reaches among the refs an earlier release filed.

Nothing is run for you that is a choice: the trunk's `history`, the discard of a stopped operation, and the adoption of a workweave no record names are printed as lines.

### Breaking: `rwv doctor --migrate` migrates what an earlier release wrote, and `--fix` does not

`rwv doctor --migrate` is a mode of `rwv doctor`: weave-wide, from the primary or from inside any workweave, whatever shape its marker or its project's index is in. It refuses `--all`, `--project`, `-w` and every other doctor flag, and prints a `[migrated]`, `[withheld]` or `[choice]` line per place; it exits 0 only when nothing remains, and a run killed part way is finished by running it again. `rwv doctor --fix` no longer migrates: it does not rewrite member keys, replace the lock merge driver, write the workweave index, or name a workweave's marker, and a verb that meets such state refuses, headed by that verb and naming `rwv doctor --migrate`, in place of repairing it as a side effect. Met while an operation stands, the refusal names instead the edit the migration makes, to make by hand, then marking the file resolved and the operation's `--continue`. `rwv materialize` and `rwv activate` no longer rebuild an unreadable `.rwv-owned-digests`. [Migrations](docs/reference/migrations.md) lists every arm, the releases that wrote its state, and the floor.

### Breaking: finding kinds and sub-kinds that name an earlier release's state are `unmigrated`

`rwv doctor` reports the state of every migration arm as one kind, [`unmigrated`](docs/reference/doctor-findings.md#unmigrated), whose `sub_kind` is the arm's token: `marker-name`, `index-path`, `member-keys`, `discard-unrecognized`, `lock-driver`, `digests-format`, `op-record-schema`, `starting-state-refs`, `branch-records`, `history-unset`, and `below-floor` for state only a release below the floor wrote. It is itemized under `--kind unmigrated`. A script that branches on `kind` or `sub_kind` in `rwv doctor --json` reads these in place of the ones it replaces, none of which is emitted any more:

| Replaced | Now |
|---|---|
| `legacy-workweave-marker` | `unmigrated` / `marker-name` |
| `unmigrated-workweave` | `unmigrated` / `marker-name` |
| `unparseable-project` / `pre-schema` | `unmigrated` / `member-keys`, or `discard-unrecognized` |
| `missing-lock-merge-driver` / `attribute-legacy` and `config-legacy` | `unmigrated` / `lock-driver` |
| the old-path half of `unreadable-workweave-index` / `rebuildable` | `unmigrated` / `index-path` |
| the old-format half of `unreadable-owned-state` | `unmigrated` / `digests-format` |
| the earlier shapes of `unrecognized-starting-state-ref` | `unmigrated` / `starting-state-refs` |
| a `unset` refusal of `rwv sync`, `rwv land` and `rwv pull` for want of a `history` | `unmigrated` / `history-unset` |
| `legacy-manifest-format`, `lock-pinned-by-name`, `workweave-drift` `symlink` and `symlink-unfetched` | none: below the floor, see below |

The `--json` schema of `rwv doctor` carries the new kind, and `rwv explain unmigrated` serves its entry.

### Breaking: state only a release below 0.25.0 wrote is refused, naming the release that migrates it

`rwv doctor --migrate` reads what rwv 0.25.0 and later wrote. The arms for state only an older release wrote are removed, along with the findings, refusals and flags that served them:

- A `rwv.yaml` project, and a YAML `.rwv-workweave` marker. A directory with no `rwv.toml` is `projectless-dir`, whose remedy is `rwv init <project> --history <h> --adopt-project-repo` and `rwv member add --adopt <path> --role <role>`; a marker that is not a current JSON marker is damaged, and a workweave's directory is adopted in place by `rwv -C <parent> workweave create <name> --project <project> --dir <workweave>`, addressed to the parent the marker still records, else the primary.
- `role = "primary"`, and the plain `merge=ours` lock driver, which reads as an absent driver (`missing-lock-merge-driver`, repaired by `rwv doctor --fix`).
- A symlink at a member's path. It reads as a missing checkout (`workweave-drift` `missing` or `missing-unfetched`), and `rwv materialize` removes the link and says so, naming the slot and its target.
- The `lock_pinned_by_name` field of `rwv status --json`.
- A `[lock]` table in `rwv.toml`, a lock entry pinned by a branch or tag name, a `workweave` field in `rwv.lock`, and workweave branches of the shape `<project>--<name>/<segment>`. Each is `unmigrated` / `below-floor`: `rwv doctor --migrate` writes nothing, lists every place, and names the release that migrates it (`[lock]`: rwv 0.27.2, `rwv -C <checkout> doctor --fix`; a name pin: rwv 0.27.2, `rwv -C <checkout> lock --commit --project <project>`; the pre-flat branches: rwv 0.25.0, `rwv doctor --fix --all`), then this release again, the oldest bridge first. Each bridge line is printed with the checkout and project it acts on filled in; for state in a commit no checkout stands on, the refusal says so instead of printing a line that cannot reach it. A `workweave` field in `rwv.lock` is read as damage, not as a newer rwv's: no release wrote one to a JSON lock.
- The `.code-workspace` and `package.json` marker written as a bare `true`.
- `rwv.toml` spellings that never shipped, `run`, `entry-point` and `retire`, are gone from the table of removed spellings, which now records the release that removed each.

### Breaking: `.rwv-op-lease` carries a schema and the release that wrote it

A lease records `schema` and `release` and is read strictly: a key it does not know, or another schema, refuses as [`unreadable-op-lease`](docs/reference/refusals.md#unreadable-op-lease), naming the release that wrote it and the upgrade. Every lease 0.27.2 and earlier wrote has neither, so it refuses the same way, as `unmigrated` / `op-record-schema`, and `rwv -C <workspace> abort --discard-unreadable-record` removes it with its operation's record.

### Breaking: every verb that writes `rwv.lock` refuses a lock it cannot read

A lock a newer rwv wrote, or one that does not parse, is refused by every verb that writes the lock from what it reads, wherever it reads it: the working tree, HEAD, or another commit a merge or replay takes in. That is `rwv cherry-pick`, `rwv pull` and `--merge-upstream`, `rwv sync`, `rwv land` and a merge-history landing, and their `--continue`, `rwv member set-branch`, `add`, `remove`, `move`, `set-url`, `place` and `pin`, `rwv update --remote`, `rwv branch create` and `switch`, `rwv workweave create`, and `rwv init --adopt-project-repo`, which wrote its first lock over one it could not read. Each read a lock that did not parse as holding no pins and wrote one that dropped them, and a newer lock as one it could rewrite. Nothing is written or committed; the refusal names the fix by where the lock is. It names, first, putting back the lock HEAD holds where that one parses, which keeps every pin; `rwv lock --commit` writes a lock that does not parse afresh, pinning nothing, and the refusal says so. A lock in another workspace's history is named with that workspace (`rwv -C <workspace> lock --commit --project <project>`), or the refusal says no checkout stands on that commit. In a workweave, `rwv sync` and its `--continue` also read the primary's working lock, and refuse a newer rwv's there before anything is replayed, naming its path. `rwv lock --merge-driver` leaves the conflict standing and names the side that does not read and why.

`rwv lock` and `rwv lock --commit`, which compute every pin from the checkouts, still write a lock that does not parse afresh. A lock pinned by name is not that: it is refused by every writer, these two among them (below).

### Breaking: the lock pin is a commit id, and `rwv status --json` lost `lock_pinned_by_name`

A member's `version` in `rwv.lock` is typed as a commit id. A lock with an entry pinned by a tag or branch name, which rwv 0.1.0–0.23.0 wrote and 0.27.2 still read, is `unmigrated` / `below-floor`: every verb that writes the lock refuses it, `rwv lock` and `rwv lock --commit` among them, and `rwv doctor --migrate` lists it, naming the bridge: rwv 0.27.2's `rwv -C <checkout> lock --commit --project <project>`, which records each name's commit id and keeps every pin. `rwv status --json` no longer has the `lock_pinned_by_name` field, and the four verbs that printed a warning for a name-pinned lock no longer do. `rwv doctor` no longer reports `lock-pinned-by-name`.

### Breaking: `rwv branch set-mode` says what it replaced, and `--json` carries `was`

`rwv branch set-mode` prints `<branch>: <was> -> <now>` when it replaces a differing record, and `<branch> is already <record>; nothing to change` for an identical one, which writes and commits nothing and prints no `target-recorded` line. Its `--json` envelope gains `was`, the record the branch held before (`null` for none), and `record` is the record it holds now. A script that read `record` as the record written reads the same value; one that assumed no earlier record reads `was`. `rwv branch set-history <h>` for the value the branch already records prints `history is already <h>; nothing to change` and runs no activation and no commit.

### Documentation

- [Build non-Bazel repos with Bazel as one
  monorepo](docs/how-to/build-non-bazel-repos-with-bazel.md) says that `rwv land
  --retire` in a workweave that has built stops at `unrecognized-root-entries`
  (`MODULE.bazel.lock` and the `.bazel-*` links), and gives the two ways
  through: `--discard-unrecognized` and `rwv workweave set-disposable`.
- Fixed: the [tutorial](docs/tutorial.md)'s disposable-sandbox setup block
  redirects `XDG_CONFIG_HOME` along with `HOME`. On a machine that sets
  `XDG_CONFIG_HOME` and keeps its git config at
  `$XDG_CONFIG_HOME/git/config`, the block wrote its test identity and
  `url.<…>.insteadOf` rewrites into the reader's real global git
  configuration.

### Upgrade: tokens a machine consumer reads under new names

A script that branches on `--json` output or on `rwv explain` tokens reads these under their current names:

| Earlier name, as it was spelled | Name now |
|---|---|
| stale-worktree-registration (a `rwv doctor` finding) | `stale-checkout-registration` |
| origin-url-mismatch (a `provenance` sub-kind of a `rwv doctor` finding) | `remote-url-mismatch` |
| stale-op-state (a `rwv doctor` finding) | `op-stopped` |
| in a raw worktree (a checkout state in a refusal) | `in a raw linked checkout` |
| not-a-repo (a VCS failure kind) | `not-a-checkout` |
| io, command-failed (VCS failure kinds) | `vcs-failed`, carrying `what` and `detail` |
| checkout-replaced, ambiguous-revision (VCS failure kinds) | `refused`, its `why` naming the reason |
| rwv backup (a verb: `list`, `drop`, `prune`) | `rwv restore-point` |
| backups (a `--json` key of `rwv backup list` and `rwv status`) | `restore_points` |
| backup (a `--json` field of `land`, `sync`, `pull`, `workweave delete` and `branch delete`) | `restore_point` |
| backup.json (the `rwv backup list --json` schema) | `restore-point.json` |
| savepoint-unfiled (a refusal) | `starting-state-unfiled` |
| orphaned-savepoint (a `rwv doctor` finding) | `orphaned-starting-state` |
| unrecognized-savepoint-ref (its sub-kind) | `unrecognized-starting-state-ref` |
| pre-flat-branch-shape (a refusal) | `unmigrated` / `below-floor` |

## 0.27.2

### Upgrade: every machine sharing a project

This release refuses, rather than reads as absent, what it does not know in a
project's files and in the machine-local state of a weave, and 0.27.1 and
earlier do not. Upgrade every machine that shares a project; a machine still
on 0.27.1 or earlier reads an unknown `[workweave]` key, or a field of a
member's `rwv.lock` entry it does not read, as absent, and on 0.27.0 and
0.27.1 its `rwv doctor --fix` removes an unknown `rwv.toml` key. [Releases across
machines](docs/explanation/joints/releases-across-machines.md) states what
each release promises a project a newer one wrote.

### Breaking: every `rwv.toml` table is strict, and `rwv.lock` too

A key no table of `rwv.toml` takes is refused at any depth: `[workweave]`, and
the tables nested in an integration's settings (a `cargo-workspace` `members`
entry, a `static-files` `files` table entry), accepted any key before. The
refusal names each key with its line and the key it is nearest to, and says it
is a typo or was written by a newer rwv than the one running, naming that one's
version and the upgrade how-to. `rwv.lock` refuses a field it does not read at
either level the same way, in place of telling you to run `rwv lock`. A value
of a known key that this rwv has no spelling for (a `role`, `history` or `type`
a newer release added) is refused the same way, as a typo or a newer rwv's.

### Breaking: `rwv doctor --fix` no longer removes an unknown `rwv.toml` key

A key this rwv does not know may be one a newer rwv wrote, and removing it
discards what it said. Plain `rwv doctor --fix` reports it and leaves it;
`rwv doctor --fix --drop-unknown-keys` removes it, keeping the checkout as a
restore point and committing only that. Every verb that rewrites `rwv.toml`
keeps a key it does not know where it stands, through a table emptied of its
known keys and a member move.

### `ignore-if-unknown`: keys an older rwv may read as absent

`rwv.toml` takes a top-level `ignore-if-unknown` list of dotted key paths
(`*` for any one map key or array element). An rwv that does not know a
listed key reads it as absent, reporting it in `rwv status` and as the doctor
warning `ignored-manifest-key`; a known key is read as ever (an entry naming
one is reported as `listed-known-key`, and the next write drops it), a retired
one still refuses, and an unlisted unknown key still refuses. No verb edits the
list: each write leaves it naming the keys present that are safe to ignore,
and a merge of `rwv.toml` merges it entry by entry. No key is listed yet. The
first release that lists one breaks every reader on 0.27.1 or earlier once:
such a release refuses `ignore-if-unknown` as an unknown top-level key, and on
0.27.0 and 0.27.1 its `rwv doctor --fix` removes the list with the keys it names. Every machine sharing a
project must run a release that reads the list before one lists a key.

### Breaking: the `[workweave]` `discard-unrecognized` setting is retired

`rwv workweave set-discard-unrecognized` is removed and refuses naming its
successor: `--discard-unrecognized` on `rwv workweave delete` or `rwv land
--continue` removes what nothing declares disposable, for that run, and `rwv
workweave set-disposable` declares paths every delete removes. A `rwv.toml`
still holding `discard-unrecognized` does not load, and `rwv doctor --migrate`
removes the key, committing only that; `rwv doctor --fix` reports it as
`unmigrated` and leaves it.

### Breaking: `rwv doctor --fix` no longer removes a ref it did not file

A ref below `refs/rwv/` this rwv did not file may be one a newer rwv filed.
Plain `rwv doctor --fix` reports it as `unrecognized-starting-state-ref` and
leaves it; `rwv doctor --fix --drop-unrecognized-refs` removes it, keeping the
commit it points at as a restore point where no branch reaches it.

### An older rwv refuses what a newer one wrote

- The verbs that write `rwv.lock` (`rwv lock`, `rwv lock --commit`, `rwv
  member pin`, `set-branch`, `add`, `remove` and `move`) refuse a lock holding
  a field or value this rwv does not know, naming the upgrade, and write and
  commit nothing. A lock that does not parse for another reason is still
  written afresh.
- A branch record a newer rwv wrote reads as `target` `unreadable` for that
  branch only; a verb that would align the workspace to it refuses, and `rwv
  status` reports the alignment as unread. A record that does not parse
  refuses the same way, rather than reading as declared.
- A workspace's alignment state naming a field or value this rwv does not know
  refuses every verb that reads it as `newer-workspace-state`, and nothing
  writes it.
- A workweave index a newer rwv wrote is `unreadable-workweave-index`
  `newer`, which `rwv doctor --fix` leaves; one that does not parse is
  `rebuildable`. The finding now carries one of these two sub-kinds. The
  rebuild refuses while a workweave's marker is a newer rwv's.
- A workweave marker a newer rwv wrote refuses as `unreadable-marker`, naming
  the upgrade, and nothing writes it again; `rwv doctor` reports it once.
- A `.rwv-owned-digests` a newer rwv wrote refuses as
  `unreadable-owned-state` naming the upgrade, and `rwv materialize` and `rwv
  activate` do not rebuild it.

### Removing a workweave

`rwv workweave delete`, and `rwv land --retire`, refuse as
`changed-since-judged` where an edit or a commit changed a checkout of the
workweave after the removal judged it.

### VCS errors

- A git that cannot start is reported as `vcs-failed`, not as
  `checkout-unreadable`, whose exit removes the checkout.
- `rwv member pin` over an old pin that names more than one commit writes the
  lock and exits 0.
- The `checkout-unreadable` exit is to remove the member's whole directory and
  let `rwv update` clone it again: removing only the VCS's entry leaves files
  `rwv update` does not clone over.

### Output

- `rwv status --json` carries `ignored_keys`, each key a project's
  `ignore-if-unknown` lists that this rwv reads as absent or that it knows.
- A refusal of `rwv.toml` that names its own repair no longer opens with "rwv
  will not rewrite a file it could not parse".

### Documentation

- [Releases across machines](docs/explanation/joints/releases-across-machines.md)
  says what an older rwv does with a project and a weave a newer one wrote, and
  why downgrading is not supported. [Upgrade to a new
  rwv](docs/how-to/upgrade-rwv.md#a-project-a-newer-rwv-wrote) says what to do
  when another machine's newer rwv wrote the project.

## 0.27.1

### Breaking: deleting a workweave keeps what nothing declares disposable

`rwv workweave delete`, and the retire of `rwv land --retire`, refuse while the
workweave's root holds entries nothing declares disposable
(`unrecognized-root-entries`), listing them, and remove nothing. Disposable by
declaration alone: rwv's own files, the paths an enabled integration's tool
generates at the root where it governs a member (cargo's `target`,
`node_modules`, `.venv`), the `[workweave]` `link` entries, `copy` entries
still byte-identical to their source, the new `disposable` list, and a
directory tree that holds no file. Age, size and name decide nothing.

- `rwv workweave delete --discard-unrecognized` removes them, with no restore
  point.
- A refused `rwv land --retire` has landed and keeps the workweave; `rwv land
  --continue` retires it once nothing refuses, and `rwv land --continue
  --discard-unrecognized` removes the entries and retires it. `rwv land` takes
  the flag only there and refuses it anywhere else (`inapplicable-flag`).
- `rwv workweave set-disposable [<path>...]` writes the `[workweave]`
  `disposable` list, the paths a project's workweaves lose without asking.
  `rwv workweave set-discard-unrecognized <true|false>` writes the
  `discard-unrecognized` setting: `true` makes every delete of the project's
  workweaves remove such entries, as the flag does. Each commits only its
  change.

### Removed spellings name what replaced them

Each verb, flag and operand rwv removed (`add`, `remove`, `role`,
`sync-to`, `backup`, `run`, `entry-point`, `retire`, `workweave
set-container`, `workweave log`, `init --adopt`, `fetch <source>`, `sync
<operand>`, `--strategy`, `fetch --no-reference`, `clone --no-reference`)
refuses with one line naming its successor, and never runs. A removed verb
refuses as `unknown-verb`; a removed sub-verb, flag or operand refuses as
`inapplicable-flag` and exits 1, where it was a usage error exiting 2.

### `rwv init`

- `rwv init` commits an `rwv.lock` with `rwv.toml` in the project's first
  commit, so a new project always has a lock; `--adopt-project-repo` does the
  same.
- `rwv init`, and `--adopt-project-repo`, activate the new project only when
  no project is active, as `rwv clone` does. With one active, `.rwv-active`
  stays as it was and `init` prints `rwv init: skipping auto-activate (project
  '<active>' already active)` and `rwv activate <name>` as the first next step.

### `rwv doctor --fix` migration commits

The commits `rwv doctor --fix` makes to migrate `rwv.toml` (member keys an
earlier release wrote, a retired `[lock]` table, unknown keys) and to declare
the lock merge driver's attribute write the working file first, so a commit
hook that reads the working tree sees what the commit migrates. A commit a
hook refuses leaves `rwv.toml` or `.gitattributes`, and what is marked for the
next commit, as `rwv doctor --fix` found them.

### `rwv member place` leaves the clone holding the entry's url

`rwv member place` leaves the clone with a remote at the entry's url, added
beside its other remotes when none has it, and says so; a key already at its
placement gains the remote the same way. `rwv member set-url` then `rwv member
place` is a whole rename. A remote name the added remote would take, held by
another url, refuses as `name` `taken` before the clone moves.

### `rwv explain` serves axis states

`rwv explain <axis>/<state>` (`rwv explain edits/dirty`) prints what a state
`rwv status` or a refusal names means, the verbs it stops and the choices it
prints. A bare state name serves the entry where one axis has it, and refuses
as `ambiguous-explain-token` where several do, naming each `<axis>/<state>`.
[Refusals](docs/reference/refusals.md#states) lists them.

### Output

- `rwv push` prints `publishing the record of <W>`, and `--dry-run` `would
  publish the record`, only where the remote's records lack what this push
  would publish. A records merge where only one side changed anything since
  their merge base takes that side and writes no merge commit.
- `rwv branch list`, `rwv status` and `rwv branch create` print a feature's
  record as `feature onto <T>, a <mode> branch`.
- A landing whose target's push branch lacks it says so in one line with `rwv
  push --branch <T>`, rather than as a `push-branch` `ahead` state; `--json`
  still reports `push-branch-ahead`.
- `rwv log --against <W> --diff` says `<n> commit(s) beyond <W> change no
  file` where a repo's commits beyond the pin change nothing, rather than
  that nothing is beyond it.
- A sync line for a member that holds work and has nothing to replay reads
  `replays nothing, keeps its commits`.
- The `config-rejected` findings of `static-files` and `cargo-workspace` no
  longer say they are safe to `--fix`; no fix clears them.

### Windows

- Two rwv processes writing the same file at once no longer let one's sweep of
  its temporary files delete the file the other has just put in place.

### Documentation

- New how-tos: [Recover work an abort, a delete or a reset
  discarded](docs/how-to/recover-discarded-work.md) and [Release a hold nothing
  can end](docs/how-to/release-a-hold-nothing-can-end.md).
- [Upgrade to a new rwv](docs/how-to/upgrade-rwv.md#install-the-new-binaries)
  upgrades through the channel the running `rwv` came from, and finds a copy
  another channel left shadowing it on `PATH`.
- How-tos cover submodule recursion, where workweaves are placed, `rwv lock
  --repo`, a diverged project branch at `rwv pull`, and a dropped member's
  checkout a landing kept.

## 0.27.0

### Upgrade: finish or abort an operation in progress first

This release writes and reads operation record schema 9 alone. An operation an
earlier release left stopped cannot be resumed or rolled back by this one:
finish it with `--continue`, or end it with `rwv abort`, on the release that
started it before upgrading. Left in progress, it is refused as
`unreadable-op-record`, and the refusal prints the lines that end it.

A project directory's `.rwv-owned-digests`, written by an earlier release, is
in a format this release does not read. Every verb that decides from it
refuses as `unreadable-owned-state`, and `rwv doctor` reports that kind as an
error, until `rwv materialize`, run once in the weave root and once in each
workweave, rebuilds it; materialize names each generated file it then records
as rwv's. A corrupt record refuses the same way.

### Breaking: spellings that change

- `rwv status` exits 3 when part of what it reports could not be read: a
  project whose `rwv.toml` or `rwv.lock` did not load, a read it names with
  `rwv status: ... could not ...`, a workspace state or an operation record
  that does not read. It still prints everything it read, and `--json` lists
  each failed read in the new `unread` array (`subject`, `reading`, `error`).
  A script that treated any non-zero exit of `rwv status` as an error now sees
  3 for a partial read; it exits 0 only when every read succeeded.
- `rwv backup` is renamed `rwv restore-point`, with its subcommands `list`,
  `drop` and `prune` (and the new `show` and `restore`); `rwv backup` is removed, and
  naming it prints a pointer to `rwv restore-point`. The copies rwv keeps are
  called restore points everywhere an operator reads them: the verb, the help,
  refusals and findings, the explain pages. The `--json` envelopes follow:
  `backup.json` becomes `restore-point.json`, and the new `show` and
  `restore` envelopes are `restore-point-show.json` and
  `restore-point-restore.json`; the `backups` key of `rwv restore-point list
  --json` and `status --json` is `restore_points`, and a
  `backup` field naming one (in `land`, `sync`, `pull`, `workweave` and
  `branch delete` output) is `restore_point`.
- Where an operation started is its starting state, not a savepoint: the
  refusal `savepoint-unfiled` is `starting-state-unfiled`, the finding
  `orphaned-savepoint` is `orphaned-starting-state` with sub-kind
  `unrecognized-starting-state-ref`, and `rwv abort` rolls every workspace
  back to where the operation started.
- `rwv init <name>` takes `--history <linear|merge|ff-only>`, required, and
  records it in the new `rwv.toml`; `rwv clone <source> --init-manifest`
  requires it the same way. `rwv init` acts on the directory it runs in: a
  directory inside a weave that is not its root, or a workweave, refuses as
  `init-inside-weave`, printing both the `rwv init` that starts a new weave and
  the `rwv -C <weave-root> init` that adds the project to the one it found.
- `rwv fetch --no-reference` is removed; `--role` selects the roles to fetch.
- `rwv clone --no-reference` is removed: `rwv clone` takes `--role` and
  `--repo`, as every other verb that narrows its members does, so `--role owned
  --role fork --role dependency` leaves the reference members out. A member
  left out is recorded nowhere, and the next `rwv update` clones it.
- A `--role` or `--repo` selector that matches no repo of the project refuses
  as `selector-matched-nothing` (`rwv status`, `lock`, `fetch`, `pull`,
  `push`, `update`, and `clone`, before any member is cloned).
- `install` is a key only of an integration with an install hook
  (`npm-workspaces`, `pnpm-workspaces`, `uv-workspace`, `cargo-workspace`).
  `rwv integration set <name> install …` refuses it on any other as
  `unknown-integration-setting`. A manifest that already holds it there loads
  as `unparseable-project` `unknown key`, which `rwv doctor` names and `rwv
  doctor --fix` removes, committing only that.
- The member outcomes of `rwv clone --json`, `pull --json` and `update --json`
  no longer carry the `skipped` status, which only `clone --no-reference`
  produced.
- A flag that only a fresh run takes, given beside `--continue`, refuses as
  `inapplicable-flag`, naming the flag and the resume.
- The `pnpm-workspaces` install hook needs pnpm 10.6 or later and fails before
  installing on an older one, naming the version it found.
- Doctor findings renamed: `stale-op-state` is `op-stopped`, and
  `stale-worktree-registration` is `stale-checkout-registration`. VCS failure
  kinds renamed: `not-a-repo` is `not-a-checkout`; `io` and `command-failed`
  are `vcs-failed`, carrying `what` and `detail`; `checkout-replaced` and
  `ambiguous-revision` are `refused`, its `why` naming the reason. [Upgrade to a
  new rwv](#upgrade-tokens-a-machine-consumer-reads-under-new-names) lists
  them.
- Every `$schema` names the schema at the release's own tag.

### `rwv adopt` moves a project of another weave into this one

`rwv adopt <weave>/projects/<name>...` moves projects of another weave, with
their member clones, into the weave it runs in. A member this weave already
holds a clone of, declared with the same url, keeps that clone, and the
incoming one, which must hold nothing it lacks (`adopt-pool-differs`), is
removed; every other clone moves to the same member path, copied and read back
first where the weaves are on different filesystems. The project repo moves
with its branch records, workweave index and state, and each of its
workweaves keeps its directory and is re-pointed at this weave. Everything is
judged before anything moves. It runs as an operation: `rwv adopt --continue`
finishes a stopped run and `rwv abort` puts everything back, from either weave
or any of the project's workweaves.

### Members change projects, and move to where their url places them

- `rwv member move <repo>... --to <project>` moves members from the project it
  runs in (or `--project`) to another, each entry with its role, fields and pin,
  in one commit per project repo, the destination's first. The clone stays
  where it is. It runs as an operation: `rwv member move --continue` finishes a
  stopped move and `rwv abort` puts both project branches back. A repo the
  destination already lists refuses as `repo-already-in-project`.
- `rwv member place <repo>` re-keys a member's entry to the path its url places
  it at and moves its clone there, carrying the pin.

### Every `rwv.toml` change has a verb

- `rwv workweave set-link [<path>...]` and `rwv workweave set-copy
  [<path>...]` write the `[workweave]` lists, naming none to clear one.
- `rwv integration set <name> <key> --unset` removes a key.
- `rwv integration swap <from> <to>` replaces an enabled integration by its
  rival in one commit, carrying the files each one authored and stripped.
  `npm-workspaces` and `pnpm-workspaces` are rivals: enabling one while the
  other is on refuses as `rival-integrations-enabled`, naming the swap, and a
  swap of two integrations that are not rivals, or of which neither is on,
  refuses as `integration-swap-unavailable`.
- `rwv integration set-enabled <name> false` strips what the integration
  authored and commits the strip with the key.
- A key `rwv.toml` does not take refuses every verb that reads the file as
  `unparseable-project` `unknown-key`, naming the repair and, where the key is
  nearest one a verb writes, that verb with the value written under it.
  `rwv doctor --fix` removes such keys, and a retired `[lock]` table, keeping
  the checkout as a restore point first and committing only the removal; it
  never renames a key. (0.27.2 reverses the removal of unknown keys: see
  below.)
- A project whose only manifest is an earlier release's `rwv.yaml` migrates by
  verbs: `rwv init <name> --history <h> --adopt-project-repo` makes the
  repository at `projects/<name>/` the project, and `rwv member add --adopt
  <path> --role <role>` declares each member.
- `rwv member set-url <repo> <url>` for a member with no clone, or whose old
  url names no remote, records the url and says that `rwv update` clones the
  member.

### Integrations

- An integration with an install hook (`cargo-workspace`, `npm-workspaces`,
  `pnpm-workspaces`, `uv-workspace`) takes `install`, default `true`; with
  `install = false` no verb runs that integration's install hook, and each one
  that would have prints a `[skipped]` line naming `rwv integration set <name>
  install true`.
- `cargo-workspace`, `npm-workspaces`, `pnpm-workspaces` and `uv-workspace`
  take `locked`: with `locked = true` the hook installs only what the lock
  records (`cargo fetch --locked`, `npm ci`, `pnpm install
  --frozen-lockfile`, `uv sync --locked`) and never writes it, and a lock that
  no longer matches the members fails the hook, naming `rwv integration set
  <name> locked false`.
- An install hook that runs and fails fails `rwv materialize`; any other verb
  prints a `[warning]` naming the integration and the tool's error, with
  `rwv materialize` to retry and `rwv integration set <name> install false`,
  and exits 0.
- pnpm writes `pnpm-lock.yaml` in the project directory, which the managed
  `lockfileDir:` key in `pnpm-workspace.yaml` names; rwv surfaces the lock at
  the weave root once it exists.
- A weave `Cargo.lock` with no resolve yet is seeded from the members' own
  locks and fetched onto, so its first resolve keeps the versions the members
  pin.
- Content that depends on the host or the weave's location is never tracked:
  gita's `repos.csv` and `cargo-workspace`'s wrapper config are per-weave
  files, kept out of the project repo, and a tracked one is untracked.
  `vscode-workspace` writes only what the project's name and settings derive.
- A weave-root link rwv surfaced at a name the project no longer declares is
  removed by the next verb that surfaces the project; one made by hand is
  reported, and `rwv materialize --remove-undeclared-links` removes it.
- `rwv setup claude --uninstall` puts back the settings file install found:
  it removes rwv's entries, and the groups, events and `hooks` object their
  removal left empty.
- Deleting a workweave, by `rwv workweave delete` or a landing's `--retire`,
  strips no integration's regions from its project checkout first: the files
  go with the directory as rwv wrote them, so a clean teardown keeps no restore
  point of rwv's own files.

### `rwv sync` carries a member's own work onto a target rewritten under it

Each workspace records, per member, the commit it last took in from its
target, at `rwv workweave create` and at each `rwv sync`. Where the target was
rewritten under a member, so that its recorded commit, or the base lineage
finds, is no longer on the target, a linear `rwv sync` carries only the
member's own commits beyond that base onto the target: a replay a conflict
stops and `rwv abort` undoes, printed as `carrying its <n> own commit(s)
beyond that base onto <tip>`. A sync that merges still refuses.

### Stopped operations

- `--continue --take-as-finished` on `rwv sync` and `rwv land` takes a rebased
  branch that no record the rebase kept describes (`replay-unrecorded`) as it
  stands: the relock pins it, no other pin moves by a guess, and the rebased
  restore point is kept after the operation ends. A rebase plan edited by hand
  so that the result holds a commit no pick made reads the same way, rather
  than as a complete replay, and the commit the rebase started from stays
  reachable.
- `--continue` of `sync`, `land`, `pull`, `update --remote` or `cherry-pick`
  refuses while a file marked resolved still holds conflict-marker lines
  (`conflict-markers-left`), naming each repo, path and line;
  `--allow-conflict-markers <path>` accepts them in that path for that run.
- Where the check of a text merge of `rwv.toml` stops a `sync`, `land` or
  `pull`, `--continue --keep working` marks `rwv.toml` resolved as it stands in
  the working copy; `rwv cherry-pick --continue` takes `--keep text-merge` or
  `--keep working` at the same stop.
- A write an operation began that a kill or a failed step cut short, in a
  checkout the operator moved since, refuses the continue as
  `interrupted-write-moved`. `--abandon-interrupted` on the operation's
  `--continue` or on `rwv abort` ends it where the checkout stands, keeping
  what it held as a restore point; on `rwv doctor --fix` it does the same for
  a write of rwv's own that no operation owns.
- An abort that meets a checkout another process holds, or one an rwv write
  was cut short in, restores every other checkout, keeps the operation's
  record and names what ends it: the wait, or `--abandon-interrupted`. Run
  again once it clears, `rwv abort` ends the operation.
- Where the target tracks, byte for byte, a generated file the workspace holds
  untracked, `rwv sync` and `rwv land` take that file out of the move's way as
  a step of the operation, which `rwv abort` puts back.
- A replay, merge or cherry-pick that the VCS ended unsuccessfully is a stop
  only where git left a stop's marks: a conflict, standing or resolved by a
  recorded resolution; for a rebase, a commit it stopped at, a step it put back
  to run again, a `break`, or a failed `exec` of the operator's; for a
  cherry-pick, a commit with nothing left to copy. Otherwise rwv's write there
  was cut short, and the operation parks naming its continue and its abort,
  with `rwv status` showing what the VCS said. This is how a VCS process
  killed under a running rwv is told from a stop on Windows, where a killed
  process exits with a code; a merge a `pre-merge-commit` hook refuses reads
  the same way.
- What the VCS wrote beside a merge is passed on verbatim. A file a merge
  driver (the lock's included) could not merge is reported as `did not merge`
  with `what the merge said: …`, in a carry's report and where a `sync` or
  `land` stops on it. A stopped checkout reads in `rwv status` and
  `rwv doctor` as `(<operation>; the VCS said: …)`, and a stop with every path
  merged and no conflict prints what the VCS said in its own output.
- `rwv abort` takes `--json`.
- A landing claim whose operation is no longer recorded is waited on while
  its lock is held, not taken over. A claim, a landing's or a state file's,
  whose holder is gone and whose removal leaves its name standing (something
  holds it open, as a scanner may on Windows) is removed again, backing off,
  within the claim budget, and then refused as `claim-left-standing`, naming
  the file and what the last removal met.
- `rwv abort --leave-target` drops the starting states of the landing it
  ends, as a whole abort does, and abort's summary line names each repo it
  counts, with its side's prefix.
- A `rwv doctor --fix --merge-edited-drift` carry that stopped on a hold (its
  branch moved again while a conflict stood, went, or was checked out
  elsewhere) carries the edits on to where the branch stands when the same
  command runs again.

### Restore points

- `rwv restore-point show <repo> <name>...` shows the paths a restore point
  holds, each with how it differs from the checkout, and the commits it holds
  that no branch reaches; with `-- <path>`, one version of a path
  (`--next-commit`, `--carried`). `--history` lists the values an abort's
  slot has held, newest first, with when and the verb that wrote each.
- `rwv restore-point restore <repo> <name> [-- <paths>...]` puts versions back
  in the checkout, first keeping what stands as a new restore point; a path
  changed since is left and named. `--merge` merges each version onto what
  stands, leaving a conflict as a conflict, and `--resolve` lets it write a
  path that stands conflicted. `--whole` puts the whole checkout back as it
  stood.
- Taking back every edit a `set-aside` restore point holds renames it
  `set-aside-taken-back`, and the restore prints the new name: it is no longer
  the only home of those versions, so `rwv restore-point prune` can take it.
- `rwv restore-point drop --dropping-kept-versions` drops a restore point that
  is the only home of versions rwv kept, such as set-aside edits; one a stopped
  operation names is never dropped.
- A restore point a stopped or interrupted write names whose ref was deleted
  outside rwv is named again at the commit the write recorded: by
  `rwv doctor --fix` (finding `unanchored-restore-point`; `rwv status` reports the
  checkout as `unanchored`), and by every verb that finishes, continues or
  walks away from that write, before anything else.

### `rwv doctor`

- New findings: `checkout-busy` (another process is writing the checkout),
  `checkout-interrupted` and `interrupted-checkout-write` (a write cut short,
  with the verb that finishes it), and `orphaned-record` (an operation's step
  records that no operation record claims; `--fix` keeps what only they hold as
  a restore point, then releases them), and `checkout-unrecorded-clean` (a
  clean checkout whose record of its moves was cleared; `--fix`, or the next
  verb that leases its workspace, records it at its tip).
- `ended-outside-record`: a checkout's record of a stopped operation stands,
  but the checkout was moved with the VCS while the stop waited, so no verb
  would continue it; `--fix` in its workspace releases the record, and the
  restore points the operation kept stay listed.
- `abandoned-trash`: a removal cut short left trees in a `.rwv-trash`
  directory; `--fix` deletes them, as does the removal run again.
- `workweave-tree-integrity` `unfinished-delete`: a workweave delete, or a
  landing's `--retire`, was cut short after the checkouts went; `--fix` runs
  `rwv workweave delete <name>` to finish it.
- `rwv doctor --fix --take-files-as-edits` records, for each checkout on a
  branch that differs from its HEAD and whose VCS holds no record of where it
  last stood (`edits` `drift left in place`), that its files stand on the
  branch's tip, so every difference reads as an edit from then on; nothing is
  written to the files.
- `rwv doctor --fix` commits what its regeneration rewrote, one commit per
  project repo naming the findings it repaired; a rewritten file that also held
  uncommitted edits keeps the rewrite uncommitted, and the fix says so.
- `rwv doctor --fix --kind <kind>` repairs only the named kinds.
- `rwv doctor --fix` repairs a weave whose directory moved: markers, the
  workweave index, the checkouts' links, operation records, leases, landing
  claims, and `file://` urls under the old root.

### `rwv member split-branch`

On a declared branch, a member whose checkout carries commits only this
branch holds, on a branch other live weave branches also declare, is reported
by `rwv lock` and `rwv status` with the line that splits it.
`rwv member split-branch <repo>...` gives each named member a branch named
after this one at those commits, switches its checkout onto it, declares and
pins it in one commit, and moves the shared branch back to the newest commit
something else holds; the old tip stays reachable from the new branch. A
member it cannot split refuses as `branch-not-splittable`, naming
`rwv member set-branch <m> <branch> --new --at <rev>` where splitting would
guess.

### Creating and removing

- `rwv clone <source> [<dir>]` makes the weave in `<dir>`, created when
  absent; a directory holding anything refuses.
- `rwv init --no-activate` creates a project beside the active one.
- `rwv workweave delete` and `rwv land --retire` remove a read-only directory
  the user owns, and refuse up front, as `unremovable-entries`, a directory
  another user owns that denies the access emptying it needs. On Windows the
  same check runs before anything is removed, and the read-only attribute is
  cleared on what the user may delete.
- A member clone or a workweave that a verb removes is first moved out of its
  path into a `.rwv-trash` directory beside it, then deleted there, so a kill
  during the delete leaves it gone rather than half there; the removal run
  again finishes it. Just before the move the tree is read again, and one that
  changed since it was judged (a commit, a branch or an edit made meanwhile)
  is left untouched (`changed-since-judged`). Where no trash can be made, the
  tree is deleted where it stands, and the verb says so.

### Waiting on another rwv

A verb that finds another rwv holding the state claim, or the landing claim
on its target, waits for as long as that process runs, however slowly a
loaded host lets it, instead of refusing once a fixed budget passes. It still
refuses (`state-claim-held`, naming the holder) where nothing shows the
holder running: its lock is free, or the filesystem has no locks, and the
claim has not changed within the budget. On Windows, a hold rwv lets go of is
released at once, not when the operating system next closes the file.

### Landing and deleting branches

- A linear `rwv land --retire` of a published feature ends 0: a project branch
  whose published copy carries nothing its target lacks is no open head.
- A push branch the deletion rule leaves on its remote is named by every
  deleting verb (`rwv branch delete`, `rwv workweave delete`, `rwv land
  --retire`) in a `published:` line, judged landed, carried or unlanded, with
  the lines that delete it; `--json` lists it in `published`.
- A landing's relock commit names the feature branch that landed.
- A landing or sync whose project tip holds an `rwv.lock` that does not parse
  refuses as `unparseable-project` `malformed`, listing the file and the
  parser's words.
- A project commit that holds no `rwv.lock` pins none of its members: a
  landing or sync taking in such a target refuses each of the workspace's own
  members as pin `none`, with the `rwv member pin` to record, and run as
  printed that pin lets the landing through and gives the target its lock.
- `rwv land --retire` no longer lists the weave-root links rwv surfaced as
  entries it did not create.
- `rwv update --remote` pins a member's branch that is checked out nowhere at
  its tip, and refuses a checkout on another branch than the one it expects,
  naming `rwv update`.

### Output

- `rwv --help` groups the verbs by workflow step, one line each.
- A verb prints each integration finding as a `[warning: <kind>]` line headed
  by the kind `rwv explain` and `rwv doctor --kind` take.
- `rwv status` counts each checkout's uncommitted files (changed, marked for
  commit, unresolved, untracked) on its row, and as `edits` under `--json`, and
  names the verb that restores a missing checkout or weave-root link.
- `--json` on `rwv branch create`, `rename`, `set-history` and `set-mode`,
  `rwv workweave create`, `rwv member move`, `rwv adopt`,
  `rwv restore-point show` and `rwv restore-point restore`.
- `rwv explain <verb>` prints the schema URLs its bundle names, and
  `--schema` prints each schema in full.
- `rwv prime` lists the working verbs of where it runs.
- `rwv each -V` prints its version.
- New `--json` fields: `restoring` in `rwv status` and `rwv doctor`, naming the
  restore point an interrupted restore was putting back; `manifest_unsettled`
  on a stopped operation in `rwv doctor`, where it waits on `--keep`;
  `base_not_held` in `rwv cherry-pick`, for a member whose range starts past
  commits the branch holds no copy of; and a `hook-failed` skip in the
  integration outcomes of `clone`, `pull` and `update`, with the tool's
  `error`.
- On Windows, every path in a command rwv prints for you to run is spelled
  with `/` (`C:/work/weave`), which every shell and git read back as the path,
  and paths in a message's prose are spelled as Windows spells them.

### Printed repairs run as printed

- A refused `rwv push` whose repos diverged from their push branches by rwv's
  own rebase prints the republish as one `rwv push --overwrite` line naming
  every repo it needs, in the terminal and in each `--json` record; a push
  already given `--overwrite` carries those flags into it.
- A reference member's untracked edits are set aside by the printed `stash
  push --include-untracked`.
- `provenance` `unresolvable-url` names `rwv member set-url <repo>
  file://…`, not an edit of `rwv.toml`.
- `pin` `diverged` names `rwv update --remote --reset-to-upstream <repo>
  --commit`, which pins the remote's branch and keeps the checkout's own
  commits as a restore point.
- An unreadable workweave marker's refusal offers deleting the marker, so the
  tree reads as a weave of its own, only where the tree's checkouts hold their
  own stores. A workweave tree whose checkouts are linked to another weave's
  stores, with an unreadable marker or copied away from its primary
  (`dangling-primary`), names that weave and offers `rwv clone` for a weave of
  the operator's own, or, for the marker, repairing it.
- A store removal refused over unpublished commits of a repo the project no
  longer lists prints the VCS's own publish of each branch, to the remote the
  branch publishes to, takes in from, or the store's only one.
- A landing refused over a target tip whose `rwv.toml` does not parse names
  the workspace where the target branch is checked out, as sync's refusal
  does, so the printed `rwv doctor --fix` runs there.
- Each `config-rejected` finding prints the setter that ends it with the value
  it leaves: `rwv integration set static-files files` without a file that is
  not there, the `files` list or `rwv workweave set-link` without a name both
  claim, and `rwv integration set cargo-workspace exclude` with a repo that
  declares its own workspace.
- `starting-state-unfiled` on a resumed `rwv cherry-pick` names the
  `--continue` that goes on once its cause is cleared, and the `rwv abort`
  that rolls it back.
- A checkout registration an operation holds names its whole repair: end the
  operation with its abort or `--continue`, then `rwv doctor --fix`.
- `dangling-reference` also names `rwv member remove <repo>` for a repo that
  is gone, and `tool-missing` names `rwv integration set-enabled <name> false`.

### Windows

- A replay records every pick through a shell that cannot start a program:
  the line git runs after each pick, and the sequence editor that keeps git's
  plan, use the shell's own builtins alone, so a landing or sync never reads a
  replay as unrecorded for want of a program the shell could start.
- Writing the index leaves no handle open on it, so git and the next writer
  can replace it.
- Removing a linked checkout runs git from outside it, since Windows deletes
  no directory a process stands in.
- `rwv doctor --fix` on a moved weave carries a `file://` url under the old
  root, a drive path included.
### Refusals

New: `adopt-pool-differs`, `adopt-pool-occupied`, `adopt-shared-member`,
`adopt-source-not-a-project`, `adopt-workweave-unverified`,
`branch-not-splittable`, `changed-since-judged`, `claim-left-standing`,
`conflict-markers-left`, `init-inside-weave`, `integration-swap-unavailable`,
`interrupted-write-moved`, `repo-already-in-project`, `revision-not-found`,
`rival-integrations-enabled`, `selector-matched-nothing` and
`unremovable-entries`. Removed: `ambiguous-workweave-address`, which nothing
could reach.

## 0.26.1

Releases the 0.26.0 code. No change to `rwv` or `rwv-each`. 0.26.0 was tagged but never published, because GitHub no longer offers the runner its Apple Silicon macOS build used. That build now runs on `macos-latest`.

## 0.26.0

### `rwv doctor --fix` keeps what a live operation holds, wherever it runs

`rwv doctor --fix` lists the savepoints first and only then reads which
operations stand, from the primary, every workweave an index records, every
workspace a checkout of a project clone is registered in, and the owner of
every lease and landing claim, so an operation that starts while it runs keeps
its savepoints. While one of those workspaces cannot be read (an index that
does not parse, a directory not there, a record this release reads only in
part) it drops no savepoint no readable record claims, prunes no registration
of a checkout in it, and removes no lease or landing claim it may own; the new
[`unreadable-holder`](docs/reference/doctor-findings.md#unreadable-holder)
finding names it with the line that ends it. A workspace gone for good that no
index records is released with `rwv doctor --fix --forget-gone-workspace
<dir>`, which refuses a directory at or under which an index records a
workweave; `rwv workweave delete` of a workweave whose directory is gone
releases the lease and landing claims it owns. No registration of a checkout in a workspace an operation's record or lease
holds is dropped by a `--fix` run elsewhere. The discard of
an unreadable record says, per savepoint, whether the checkout and each branch
it filed still stand at the tip it recorded. A savepoint or registration seen
through several checkouts of one store is reported once.

### A landing lands a pin put back by name

`rwv land` recorded every member checkout ahead of the feature's lock at its
tip, so a pin put back with `rwv member pin <m> <rev> --commit` landed the tip
instead, after the refusal had shown `<rev>` and `--allow-member-change` had
consented to it. Now a landing records a checkout over the committed pin only
for an `owned` or `fork` member whose checkout holds commits the target's pin
lacks, reporting it as `<member>: lock behind HEAD by <n> commits — the landing
records <tip> in place of the pin <pin>` (`relocked` under `--json`); every
other member lands at the pin the feature committed, a `dependency` or
`reference` member's always. The refusal, the reported member changes and the
landed lock read the same pins. The `--allow-member-change` consent printed by
`target` `member changes` keeps the flags the landing was run with, such as
`--retire`.

### Upgrade: finish or abort an operation in progress first

An operation a release before this one left in progress cannot be resumed or
rolled back by this one: its `.rwv-op` carries no record schema (this release
writes and reads schema 8 alone). Finish it with `--continue`, or end it with
`rwv abort`, on the release that started it before upgrading. Left in
progress, it is refused as `unreadable-op-record` by every verb that reads it
in a workspace whose marker this release reads, and `rwv status` there reports
it; inside a workweave whose marker an earlier release wrote, every verb
refuses on the marker first, naming `rwv -C <primary> doctor --fix`. The
record's refusal prints the lines that end the operation, in the order they
run: `rwv -C <primary> doctor --fix` while the marker of the workspace holding
the record is unmigrated, `rwv -C <that workspace> doctor --fix` while its
`rwv.toml` names keys an earlier release wrote, then `rwv -C <that workspace>
abort --discard-unreadable-record`, which moves nothing back and lists what it
leaves, each member stopped in a rebase included. A record this release cannot
read whole, whatever failed in it, is refused the same way, plain `rwv abort`
included.

A workweave's `.rwv-workweave` marker now records the workweave's name. One
`rwv doctor --fix` in the primary writes the name into every marker an earlier
release wrote, the markers of workweaves made with `--dir` outside the
workweave container included, reading it from the workweave index that release
kept at `projects/<project>/.rwv-workweave-index`; it then rebuilds the index
into the project clone and removes that file. A workweave no record names is
reported with `rwv -C <primary> workweave create <name> --project <project>
--dir <dir>`, which names it, after the lines that end any operation holding
the primary. While an operation's record stands, no `rwv doctor --fix`
anywhere in the weave drops its savepoints: the workspaces it reads for
records are the primary, every workweave an index records and every
workspace a checkout of the project clone is registered in, and where one
cannot be read it keeps every savepoint and says why. The primary's `rwv
doctor --all` names each workweave whose own checkout still holds the earlier
keys or merge-driver line (`unmigrated-workweave`) with `rwv -C <workweave>
doctor --fix`. Set the trunk's history (`rwv -C <primary> branch set-history
<h>`) once its records are in place, before any workweave lands; a merge base
naming the earlier keys reads as the rename makes it, so a workweave forked
before the upgrade changes no history by landing. [Upgrade
rwv](docs/how-to/upgrade-rwv.md) gives the order the steps run in and the
command that migrates each part.

### The `.rwv-fetched` file is no longer written

Nothing read the per-remote fetch times it held. A file an earlier release left in a store is harmless and is neither read nor removed.

### Upgrade: a state file from another release fails as unreadable

Beside the op record, which carries a schema number, the JSON state files rwv
keeps (the workweave marker, the workweave index, the workspace state, the
owned-digests ledger, the op lease) carry no format number. One written by
another release that this one cannot read fails as unreadable with the verb
that repairs it (`rwv doctor --fix`, `rwv materialize`, or the lease's own
exit), not with a message naming the release that wrote it. Where a wrong read
would be dangerous, the op record's schema number says which release wrote it.

### Breaking: a member entry's `version` is `branch`, and `submodules` is `recurse-submodules`

`rwv.toml` names the branch a member tracks with `branch` and its submodule setting with `recurse-submodules` (`true`, the default, or `false`); the earlier `version` and `submodules` keys are not read, and a project whose entries name one does not load. `submodules = "skip"` is `recurse-submodules = false`, and `submodules = "local"` is the default, so it is dropped. `rwv doctor --fix` renamed the keys in every checkout from this release to 0.27.2; later releases migrate them with `rwv doctor --migrate`.

### Verbs renamed, split or removed

- `rwv sync-to` is `rwv land`: it lands the checked-out feature into its target.
  `rwv sync` takes new work into the checked-out branch and has no positional
  argument; it takes in the target, or `--from <branch>` merges one in.
- `rwv add`, `rwv remove` and `rwv role` are `rwv member add`, `member remove`
  and `member set-role`; `rwv member` also has `pin`, `set-branch`, `set-url`
  and `set-recurse-submodules`.
- `rwv init --adopt` is removed: `rwv clone <source>` is the one verb that takes
  a project from a remote. A repository with no `rwv.toml` refuses as
  `not-a-project` and leaves nothing on disk; `rwv clone <source>
  --init-manifest` writes the skeleton `rwv.toml` and its first commit instead.
  `rwv pull --reset-to-upstream` takes no operand and resets the project repo;
  a member resets through `rwv update --remote --reset-to-upstream <m>`, and a
  member branch other than the one the workspace expects is `<m>:<branch>`.
  `rwv member set-url projects/<name> <url>` records the project repo's url
  remote. `rwv backup drop <repo>` takes names or `--all`; the bare form
  refuses. `--set-branch` and `--set-new-branch` take `<m>=<branch>` and the
  start is its own flag, `--pin <m>=<rev>`.
- `rwv fetch <source>` is `rwv clone <source>`. `rwv fetch` takes no source: it
  prunes and fetches every remote of every repo, and moves no branch, checkout
  or lock.
- `rwv workweave <project> <action>` is `rwv workweave <action>`, with
  `--project`. `workweave set-container` is `workweave
  set-default-create-basedir`; `workweave log` is `rwv log`.
- `--strategy`, `--allow-stale-lock`, `--discard-local-commits`, `--frozen`,
  `--detach-checkouts`, `--abandon-foreign-tip` and `push --force` are removed.
  How a repo takes in is the branch's `history` (`linear`, `merge` or
  `ff-only`), recorded with `rwv branch set-history` and overridden for one run
  with `--history`.

### New verbs

- `rwv branch` creates, lists, renames and deletes weave branches and records
  how each is used: a `feature` onto a target, or `declared`. `rwv branch
  delete` deletes the branches that belong to a weave branch once everything on
  them has landed, and keeps the rest with the reason.
- `rwv switch` opens a weave branch, or `--detach <rev>`, and aligns the members.
- `rwv land` lands a feature into its target, with `--target`, `--history`,
  `--allow-member-change`, `--retire` and `--keep` for a conflicting `rwv.toml`.
- `rwv cherry-pick <project-rev>` ports one project commit onto the checked-out
  feature, in each repo it moves.
- `rwv pull` fetches, fast-forwards the project branch and updates the members;
  `--merge-upstream` and `--reset-to-upstream` handle a diverged branch.
  `rwv update --remote` takes the same two flags and `--continue`.
- `rwv log` shows the log of every repo of the project; `--against <W>` lists
  what a weave branch's pins lack.
- `rwv backup list`, `drop` and `prune` manage the refs rwv keeps before a step
  that would leave a commit or an uncommitted edit unpreserved.
- `rwv push --branch <W>` pushes another weave branch; `--overwrite <repo>`
  replaces a diverged push branch after keeping its remote tip as a backup.

- `rwv integration set-enabled <name> <true|false>` and `rwv integration set
  <name> <key> <value>` write an integration's `enabled` flag and settings,
  committing the file and its regenerated outputs; turning one off deletes
  nothing and names `rwv materialize` as the step that strips what it authored.
  A key the integration does not declare refuses as
  `unknown-integration-setting`.

### Every operation that stops is resumed or rolled back the same way

`sync`, `land`, `pull`, `update --remote` and `cherry-pick` each leave an
operation record when a conflict stops them, and each accepts `--continue`.
`rwv abort` restores every repo to the savepoint taken before the operation
moved it, from either workspace. What it discards is kept first: a branch tip
it resets, and the working copy it discards, in one backup slot per branch and
per checkout (`<branch>/aborted`, `<branch>/aborted-working-copy`), listed by
`rwv backup list`; an earlier value stays in the VCS's own history of the slot.
A commit made by hand at a stop is kept by `abort`, and so is one another
workspace put on a branch while the operation was stopped, whether that branch's
checkout was mid-merge or mid-rebase.
`--continue` reads such a move before it goes on, as the start of an operation
does: it refreshes the checkout, or refuses with the choice that clears it. A
merge or copy stopped in a checkout whose branch moved is refused, since
concluding it would record the move's reverse; `rwv abort` is the way out.
A landing that wrote its target and finds it moved at `--continue` offers
`rwv abort --leave-target`, the abort that runs there. `--continue` takes in a
member merge `pull` began and the operator committed by hand, pinning it, and a
port's copy finished by hand with commits on top of it, copying nothing again.
`--keep` keeps no backup of the `rwv.toml` it writes over, which held only the
stop's own text. `rwv doctor` in a workweave stopped mid-operation does not
report, or `--fix`, a member the operation has yet to place. A failed VCS
command is printed as the command line that ran.
A landing's target that something else moved since is refused;
`rwv abort --leave-target` ends the landing and leaves the target as it
stands.

- `update --remote --continue` concludes a member merge whose conflicts are
  marked resolved, as `pull --continue` does, instead of refusing it as
  `edits mid-operation`.
- `pull --reset-to-upstream` killed before or after its reset is finished by
  `pull --continue`, which ends the operation instead of exiting 0 with it
  still recorded.
- A landing killed once it leased a workspace whose checkout it moves in place
  is finished by `land --continue`, which no longer refuses on its own lease.
- Plain `rwv abort` of a landing that carried a dependent, killed once landed,
  puts the dependent back with the rest instead of refusing over the pin its
  carry wrote.
- A merge stopped in a checkout whose own record of where it stood is gone
  still refuses at `--continue` where its branch moved, reading the tip the
  merge began from.
- `rwv status` reports a checkout held as `edits` `drift left in place` with
  the choice that clears it, instead of a pin choice that refuses.
- `sync --continue` names `rwv abort` alone where the branch its rebase moves
  was deleted.
- `cherry-pick --continue` names each path recorded by hand for the next
  commit that the ported commit records beyond its own change.

### What a verb makes after its record is gone

`rwv sync`, `rwv land` and `rwv pull` make the source's new member checkouts
only once the operation's record and savepoints are gone, by the alignment
`rwv update` runs; `rwv abort` therefore never meets a checkout the operation
made. A kill in that tail leaves a finished operation and a workspace `rwv
status` and `rwv doctor` name as unaligned, which `rwv update` converges.
A `rwv land --retire` killed in its last instant leaves orphaned savepoints
that `rwv doctor` reports and `rwv doctor --fix` clears, keeping the seat's
pre-rebase tips as backups, and the record of the branch it deleted, which no
reader counts and the next deletion-rule run drops. `rwv land --retire` from
the primary applies the deletion rule to its branches like any retire. A
published declared line is retired by `rwv branch set-mode <b> feature
--target <T>` and then `rwv branch delete <b> --discard-unlanded
--delete-remote-unlanded`; each refusal on the way prints the two lines as one
choice.

### A conflict in `rwv.toml` stops with the entries it concerns

A merge or rebase that conflicts in `rwv.toml`, or whose result differs from
the merge of both sides' values, stops with the entries concerned and the
choices that resolve them. `--continue --keep yours|incoming|text-merge` writes
the file by value; a file edited since the stop is never written over.

### Refusals name their repos, states and choices

A refusal that judged repo states is printed, and carried under `--json`, as one
record per repo and axis (`edits`, `checkout`, `push-branch`, `name`, `publish`,
`target`, `history`, `protected`, `port`), with the facts and the choices that
clear it. A printed `rwv` choice leaves unfilled only a `<...>` placeholder for a
value only you can choose: a branch or workweave name, a target, a history, a
revision. `rwv explain <token>` serves
each token. Refusals removed with the removal of what they judged include
`dirty-checkout`, `unmerged-commits`, `uncommitted-work`, the `mid-operation`
refusal (the VCS-error kind of that name, which `rwv explain mid-operation`
serves, stays) and `push-from-workweave`; `unsupported-vcs-tool`, `missing-vcs-tool`,
`filesystem-without-exclusive-publish`, `savepoint-unfiled`,
`replay-unrecorded` and `abort-in-its-workspace` are new.

A choice judged in another workspace runs there, spelled with `-C`: the target's
member on a branch of its own, a checkout that blocks a prune (freed with
`rwv member remove <path> --delete` in the workspace holding it), and a stranded
checkout, each printed with its path. A landing's `pin unpinned` offers the lock
alone, a branch's dependents are no `--target` candidates, `update --remote` at
a diverged pin offers `--reset-to-upstream`, and a stopped operation whose
`rwv.lock` is unresolved prints the mark-resolved, the continue and the abort.
A merge the VCS resolved from its own recorded resolution stops as a conflict,
`rwv backup list` reads the checked-out commit's members while the working
`rwv.toml` is not a manifest, and a landing onto an unparseable target manifest
refuses as a sync does.

### Branches are recorded by weave branch, not by ephemeral names

A workweave's branch is the project repo's `<project>--<name>` branch, with a
record, and each member's branch of the same name. The ephemeral
`<project>--<name>/<segment>` branches, the ownership receipts and the
`branch-discipline`, `dangling-ref-receipt` and `pre-flat-ref-receipt` findings
are gone. A weave branch an earlier release made has no record: `rwv branch
set-mode` records it. A member still carrying the old branch shape refuses
`rwv workweave create` and `rwv update` with `pre-flat-branch-shape`, naming
the release to step through. `rwv update` records which branch a workspace
aligned its members for; `rwv status` lists a workspace without it as `project
unaligned`.

### `rwv doctor` reports what the VCS records without naming git's model

`index-drift` is `record-drift` with sub-kind `live-recorded`, and
`working-tree-drift` keeps `live-edits`. `--merge-edited-drift` and
`--set-aside-edited-drift` carry a checkout's edits onto a moved branch.
`--release-unreadable-claims`, `--release-unreachable-claims` and
`--release-unreadable-claims-on` release claims a dead holder left. New
findings: `alignment`, `pin`, `unreadable-op-record`, `claim-owner-unreachable`,
`claim-unreadable`, `claim-holder-unreachable`, `claim-unopenable`,
`history-disagreement`, `lock-merge-driver-unreadable` and
`missing-lock-merge-driver`. `--adopt-detached-checkouts`,
`--reattach-checkouts` and the legacy-index and merge-driver-config findings
are removed.

### `rwv.lock` merges through its own driver

`rwv.lock` merges by `rwv.lock merge=rwv-lock` in `.gitattributes` and
`merge.rwv-lock.driver` in the clone's config, which `rwv init` and `rwv
clone` write; `rwv lock --merge-driver` is the plumbing the config names. The
`rwv-ours` setup an earlier release wrote is refused as
`missing-lock-merge-driver`; `rwv doctor --fix` replaces it. `rwv lock --repo`
records only the members a selector matches, never moving a pin backward.

### Other flags

Also new: `rwv sync --reset-to-target`, `rwv activate --update`, `rwv branch
set-history --unset`, `rwv cherry-pick --mainline` and `--except`, `rwv clone
--no-reference`, `rwv member add --no-recurse-submodules`, `rwv member pin
--commit`, `rwv member set-branch --url`, and `--discard-unpublished` on `rwv
member remove --delete`, `rwv workweave delete` and `rwv land --continue`.
Removed: `rwv workweave create
--discard-uncommitted` and `--discard-unmerged-commits`, and `rwv workweave
delete --discard-unmerged-commits`, whose successor is `--discard-unlanded`.

### Removed readers of older state

The reader of the workweave index at `projects/<project>/.rwv-workweave-index`
is removed: a file there refuses as `unreadable-workweave-index`, and `rwv
doctor --fix` rebuilds the index into the project clone from the workweaves'
markers, recording the container the file named as the basedir, so new
workweaves keep going where that release put them. The health floor file and its
`health-floor-too-low` refusal are removed. `rwv.yaml` is still reported as `legacy-manifest-format` and still has no
`--fix` arm.

### `rwv workweave create` takes a branch and a place

`--new-branch`, `--branch` and `--detach` say which branch the workweave opens;
`--target`, `--declared`, `--set-branch`, `--set-new-branch`, `--pin` and `--at`
shape a created one. `--dir` places the workweave at exactly a path and
`--basedir` under a directory, in place of the default
`rwv workweave set-default-create-basedir` records. With no branch flag the
workweave is a feature under the minted name `<project>--<name>`. `--from`,
`--replace-existing` and `--capture-dirty` are removed: what the invoking
workspace holds uncommitted stays there and is reported.
`rwv workweave delete` applies the deletion rule to the workweave's branch and
takes `--discard-unlanded`, `--delete-remote` and `--delete-remote-unlanded`.

### Removing a member's clone keeps what only it holds

- `rwv member remove --delete` in the primary, and a landing or sync that
  prunes the primary's clone of a dropped member, refuse while the clone holds
  anything whose commits no remote-tracking branch reaches, and name each:
  a branch, a tag, a backup, edits the VCS set aside, a checked-out commit on
  no branch. A branch whose commits a remote holds no longer blocks it.
- The uncommitted-changes refusal of such a removal offers only to commit the
  edits: setting them aside would leave them in the clone being removed.
- Each submodule store inside the clone is asked the same question, checked
  out or not, and what it holds is named with the submodule's path, or, for a
  store with no checkout, the store's. A tag on a tree or blob no
  remote has counts; a remote-tracking branch of a remote the clone no longer
  has does not count as a remote reaching anything.
- The removal fetches the clone's remotes, and each submodule's, before it
  asks, so a commit a remote dropped since the last fetch is the clone's
  alone. A remote that does not answer refuses `member remove --delete`
  (`remotes-unconfirmed`), which offers `rwv member remove <repo>` without
  `--delete`; a landing or sync skips that prune and says so.
- The primary's `rwv doctor --fix` keeps the registrations of a workweave
  whose recorded directory is gone, and its index entry
  (`stale-worktree-registration` `workweave-directory-gone`): it names `rwv
  doctor --fix` run inside the moved workweave and `rwv workweave delete
  <name>`, which now deletes a workweave whose directory is gone. A workweave
  delete or a landing's or create's clean-up drops only registrations inside
  the directories it removed.
- A record whose branch exists nowhere, the kind a kill at its last write
  leaves, counts as no dependent for any verb, as it already did not for the
  deletion rule's sweep that drops it.
- `rwv cherry-pick --continue` over a copy whose branch moved outside the
  checkout refuses as moved, naming `rwv abort` alone, also where the checkout
  records nothing of where it stood.
- The alignment `rwv update`, `rwv sync`, `rwv land` and `rwv pull` run moves
  each checked-out submodule of a member that recurses into its submodules to
  the commit its member records, where it is on no branch and holds no edits,
  fetching the commit only from the copies the canonical clone holds. One on
  a branch, holding edits, on a commit nothing else in its store holds, or
  whose commit is held nowhere here is left, with a line naming why and the
  VCS line that moves it. A submodule left behind its member is judged
  `edits` `submodule behind`, whose one choice moves it.
- A removal asks each submodule checkout it takes for its own edits, whatever
  the member's `ignore` setting for it, and counts a commit only another
  worktree of a submodule's store holds.
- `rwv member remove --delete --discard-unpublished` removes the clone with
  what no remote is confirmed to hold, a remote that does not answer counting
  as holding what it last gave, and lists what went first. Both refusals, and
  `rwv doctor`'s `orphaned-clone`, offer it.
- A workweave's checkout keeps its submodules' stores, and `rwv member remove
  --delete` there, a sync's prune, `rwv workweave delete` and `rwv land
  --retire` ask each the same question before the checkout goes. A workweave
  whose checkouts keep none asks no remote. `rwv workweave delete` takes
  `--discard-unpublished`; a submodule store holding only what it fetched,
  nothing made, tagged or set aside there, is judged without its remote, so
  a workweave whose submodules were never touched is deleted and retired
  offline. A repository committed as a gitlink `.gitmodules` does not
  describe is listed as a submodule store. A workweave whose directory is
  gone is deleted by the deletion rule over the branch its registration
  holds. `rwv land` takes `--discard-unpublished` only with `--continue` at
  the retire stop, which lists what goes; a retire it refuses leaves the landing done and
  the workweave in place, and `rwv land --continue`, or `rwv land --continue
  --discard-unpublished`, retires it.
- A landing or sync that does not prune a checkout always prints the checkout,
  why, and the removal that takes it later, `rwv -C <ws> member remove <repo>
  --delete` where it was typed elsewhere; the refusal names `rwv doctor --fix`
  for a savepoint it holds.
- `rwv doctor`'s `orphaned-clone` and `unknown-segment-clone` name `rwv member
  remove <path> --delete` where they said to remove the directory by hand.
- `target moved mid-operation` offers the landing again with the flags it was
  started with; `alignment project detached` offers `rwv switch` with the
  branch the project repo left and the commit it holds, and no longer `rwv
  update`, which refuses the same state.
- `rwv abort --discard-unreadable-record` lists a repo it leaves stopped in an
  operation with the line that ends it.
- `rwv pull` reads the upstream tip's `rwv.toml` before it moves the project
  branch, and refuses one that does not parse (`unparseable-project at`), as
  `rwv sync` does, for a fast-forward, `--reset-to-upstream` and
  `--merge-upstream` alike.
- `rwv workweave delete` and `rwv land --retire` remove the workweave's
  directory whole, and first name in one line the entries of its root rwv did
  not create. A checkout a prune or a delete removes goes with its ignored
  files.
- At a stop while a dependent branch is carried along, the conflict legend
  names the carried branch as yours. A carry whose replay drops a commit
  keeps the branch's `rebased` backup past the operation; the line naming any
  other `rebased` backup says it is kept while the operation runs.

### Contributor gate: the kill matrix is a named stage

`scripts/ci-local.sh` no longer runs the kill matrix by default. `--stages=kill-matrix`
runs it. Run it before a release and when a change touches an operation's
steps, pause points or abort. `--tier=release` is every default stage, it, and
`git-floor`, which runs the suite against the oldest git rwv runs on.

### Refusals removed

Removed with what they judged: `dirty-project-dir`, `foreign-workweave-in-target-dir`,
`health-floor-too-low`, `lock-state-mismatch`, `missing-lock`,
`not-fast-forwardable`, `owned-branch-moved`,
`project-push-withheld`, `project-repo-off-canonical-branch`,
`receipt-revision-uncanonical`, `replace-target-holds-work`,
`retire-not-converged`, `retire-unpruned-checkout`, `store-claims-unreadable`,
`store-still-claimed`, `target-diverged-mid-op`, `target-lock-behind`,
`unowned-branch-in-namespace`, `unpushable-repo-branch`, `version-is-a-pin` and
`workweave-name-taken`. New: `not-a-project`, `pre-flat-branch-shape`,
`remotes-unconfirmed`, `unknown-integration-setting` and `unreadable-op-lease`.

### Git 2.43 or newer is required

Every verb that reads or writes a repository checks the `git` on `PATH` first and
refuses `unsupported-vcs-tool` below 2.43, or `missing-vcs-tool` with none. A
project merge is always computed as a tree, and under a derived-content policy
it reads `.gitattributes` from the commit it keeps rather than from any
checkout's files. git reads attributes from a commit only from 2.41, and
crashes computing a merge that way before 2.43.

## 0.25.0

### A workweave checkout whose pinned commits went with a deleted clone can be relinked

When the canonical clone was deleted while a workweave's lock pinned a commit
it had not pushed, no clone held that commit again. `rwv fetch --project` then
`rwv doctor --fix` reported `workweave-drift/dangling-link-unfetched` with the
same advice forever, and `--fix` retracted the ownership receipt for the
workweave's branch. The finding now says the pinned revision may be in no
clone, and `rwv doctor --fix --abandon-lost-pins` relinks the checkout onto the
workweave's branch created at the canonical clone's HEAD, keeping every file,
so the lost commits' changes stand as edits. The receipt is kept: a receipt
whose workweave holds a checkout of the store with a dangling link is no
longer a `dangling-ref-receipt`.

### `rwv fetch` in a workweave no longer moves the primary's branches

Run in a workweave, `rwv fetch` aligned the primary's canonical clones to the
workweave's `rwv.lock`. Once the primary's branch had moved past the
workweave's pin, the fetch refused as "not a fast-forward"; with the
workweave's pin ahead, it fast-forwarded the primary's branch to it. It also
fetched nothing into a canonical clone that was on disk but lacked the pinned
revision, so the `workweave-drift` / `missing-unfetched` and
`symlink-unfetched` advice did not work when followed.

A fetch in a workweave now moves no branch or checkout in the primary. Where a
canonical clone lacks a revision the workweave pins, it fetches from that
clone's remote, and where one is not on disk, it clones it at the primary's
own pin. It then creates the workweave's missing worktrees, as before, and
does not rewrite the workweave's `rwv.lock`. Both findings now name that one
step.

### A workweave checkout that is gone or cannot be opened is given back on its own branch

A workweave member checkout removed by hand, or left unopenable when its
canonical clone was deleted and cloned again, could not be restored by the
advice rwv printed. `rwv fetch` in the workweave and `rwv doctor --fix` refused
with `owned-branch-moved` and told the operator to delete the workweave's
commits, or failed on the stale worktree registration; after
`missing-canonical-clone`'s `rwv fetch`, the checkout stayed broken and doctor
reported it as live edits.

Both verbs now give the checkout back through what the canonical clone still
holds for it, moving and deleting no branch: its registration of the checkout,
whose link alone is rewritten; else the workweave's branch at its own tip,
commits the lock does not hold included; else that branch created at the
pinned revision, which `--fix` says. A checkout that keeps its files keeps
them. Doctor reports an unopenable checkout as the new `workweave-drift`
sub-kinds `dangling-link` and `dangling-link-unfetched`, never as live edits,
and from inside the workweave too. `missing-canonical-clone` names
`rwv fetch --project <project>` at the primary weave, then `rwv doctor --fix`.
`rwv workweave log` reports a member checkout missing from the workweave or
its parent as missing, not as a failure to run git, lists the branch's unique
commits while its checkout is missing, and with `rwv each` names a repair that
works. `owned-branch-moved`
names keeping the commits before deleting them.

### `placement-disagreement` retires the workweaves holding the clone before the move

Moving a canonical clone to the path its URL places it at strands every
workweave worktree of it: git can no longer open the checkout, and the
workweave cannot take the re-key. In the primary weave the finding now names
each workweave holding a worktree of the clone and puts landing and retiring
it (`rwv sync-to --retire`, after committing or stashing its edits) before the
move, re-key and `rwv lock`. In a workweave it no longer advises a move, and
points at the primary weave. The `--json` record carries this as `converge`.

### `dangling-reference` names the re-key when the checkout moved to its placement

An entry whose checkout was moved to the path its URL places it at, before the
entry was re-keyed, was reported as a `dangling-reference` advising
`rwv fetch`, which clones the URL a second time at the recorded path, and the
moved checkout as an `orphaned-clone`. The `dangling-reference` now names the
re-key and `rwv lock`, its `--json` record carries the path as
`clone_at_placement` (`null` otherwise), and the moved checkout is no longer
reported as an orphan.

### `orphaned-clone` names `rwv add --adopt` at the clone's placement

`rwv doctor`'s `orphaned-clone` advised `rwv add <url>`, which registers a
clone only when it already sits where its URL places it; for a clone anywhere
else it makes a second clone and the finding stays. The advice now names
moving the clone to that path under the primary weave root, unless it already
sits there, and `rwv add --adopt` with that path.

### `unrecognized-savepoint-ref` prints a deletion that runs, once per clone

The finding advised `git update-ref -d <ref>` without naming a repository, so
run from the weave root, where `rwv doctor` runs, it failed or deleted nothing.
It now prints `git -C <repo> update-ref -d <ref>` with the repository's
absolute path. A ref seen by the primary and its workweaves, which share one
ref store, is reported once instead of once per checkout.

### A plugin run with no project selected receives the workspace

At a primary with no project selected, including the state `rwv doctor --fix`
leaves after removing an unreadable `.rwv-active`, plugins receive
`RWV_WORKSPACE` without `RWV_PROJECT`, where before they received neither, and
the `resolution` block in `--json` output carries `workspace` without
`project`, where before it was absent.

### An op record rwv cannot parse no longer traps the weave in a loop

When a parked `sync` or `sync-to` left an op record that did not parse, the
error said to remove the file. Doing so left the op's lease on its other
workspace and its checkouts mid-rebase. `rwv sync-to` then refused with
"`rwv abort` to discard", and `rwv abort` answered that no operation was in
progress. Now:

- `rwv abort` aborts a record whose op id, verb, project and workspaces parse.
  It says what failed to parse, reads none of the record's tips, and restores
  only repos at their savepoint or mid-op. It refuses every other repo as
  `foreign-tip`, which `--abandon-foreign-tip <repo>` settles.
- A record where even those fields do not parse is refused by name. The error
  lists what removing it leaves and how to clear each part: checkouts
  mid-rebase or mid-merge, the lease on the record's `target`, and the
  savepoints.
- A lease whose owner records no matching op is refused as `dead-op-lease` by
  `rwv sync`, `rwv sync-to`, `rwv abort` and `rwv status`. The refusal names
  the workspace where `rwv doctor --fix` releases the lease.
- `rwv doctor` reports a record whose header parses as `stale-op-state`, and
  `--fix` keeps that op's savepoints instead of dropping them as orphaned.

### A `go.work` that cannot be read stops `go-work` activation

When the `go.work` at the weave root could not be read, `go-work` treated it as
having no `use` entries, so entries for repos no longer in the project stayed
in it. The unreadable file is now an error that names it.

### `rwv doctor --fix` deletes the branches of seats removed by hand

A seat's directory deleted by hand leaves its worktree registration in the
store, and git refuses to delete a branch a registration holds even when its
directory is gone. `rwv doctor --fix` dropped those registrations only in
stores a manifest lists, so in any other store each safe stale ephemeral
branch the seat left failed with git's "used by worktree" error. Before its
first delete in a store, `--fix` now drops that store's registrations of
removed worktrees, listed in a manifest or not, and prints a line for each.
A locked registration stays, with the branch it holds.

`stale-worktree-registration` now carries a `sub_kind`, and its `--json`
records name the registered path `worktree_path` where they said
`missing_path`. `directory-gone` is the registration whose directory is gone,
which `--fix` drops as before. `directory-stands` is one whose path holds a
directory without the `.git` file that links it to the repo, as when something
copied over a checkout: `--fix` no longer drops it, because the files there may
be yours, and the finding says so and says what to do — move the directory
away, then run `rwv doctor --fix`.

### A member a workweave's sync prunes no longer keeps the primary's clone claimed

When `rwv sync` or `rwv sync-to` pruned a member's checkout in a workweave,
it removed the worktree but left the branch the workweave was given in the
primary weave's clone, and rwv's ownership receipt for it. `rwv remove <path>
--delete` in the primary then refused with `store-still-claimed` for as long
as the workweave existed. The prune now releases the clone as `rwv workweave
delete` does: the branch is deleted, with its receipt, once the workweave's
parent or the primary weave holds its commits. A branch holding commits
neither holds stays, and a warning names it.

`rwv remove <path> --delete` in a workweave releases the clone the same way.
It deleted the branch when the clone's own checkout held its commits or when
nothing had been committed on it since rwv created it; it now deletes it when
the workweave's parent or the primary weave holds its commits, and otherwise
keeps it with a warning. That warning reads as `rwv workweave delete`'s does.

`rwv workweave delete` no longer follows its warning about a branch it keeps
with a second line calling the same branch one rwv did not record.

### Breaking: `rwv remove --delete-shared-clone` without `--delete` is a usage error

`rwv remove <path> --delete-shared-clone` without `--delete` is refused as a
usage error, exit 2, naming the missing `--delete`. v0.24.0 accepted the
combination and went on to look the path up in the manifest.

### Breaking: a repo path of `(project)` is refused, and a manifest keying one does not load

`(project)` is how the project repo is named wherever a repo is a key, so a
member at that path could not be told from it. `rwv add` refuses the path with
the new refusal `reserved-repo-path`, listed in `docs/reference/refusals.md`,
and an `rwv.toml` with a `[repositories."(project)"]` entry fails to parse,
naming the key; rename the member's path.

### A new project starts with no integration warnings

`rwv init <name>` printed two warnings about the project's
`<name>.code-workspace` as soon as it created the project, because nothing had
written that file yet. It now writes the integration files an empty manifest
implies before it activates the project, so a fresh project, and the `init`,
`add`, `fetch`, `activate` sequence that follows, prints no warning and leaves
`rwv doctor` nothing to report. `rwv init --adopt` still writes none: the
adopted project's members are not on disk until `rwv fetch`. A missing
`.code-workspace` is reported once rather than twice, by `rwv doctor` and every
other verb that reports it.

### `rwv materialize` reports missing and drifted integration files

`rwv activate` and `rwv workweave create` warned about an integration file that
was missing or had drifted, and `rwv materialize` said nothing. All three now
run the same report and word it the same way, naming `rwv doctor --fix`. It
runs after the install hooks, so a lock file the hooks write is no longer
reported missing just before they write it.

### A member adopted outside a registry directory is found on disk

`rwv add --adopt vendor/other` recorded the member, but `rwv doctor` then
reported it as a dangling reference and advised `rwv fetch`, which skipped it
because the clone was already there. Only checkouts under a registry directory
such as `github/`, at `<registry>/<owner>/<repo>` depth, were counted as on
disk. Every member a manifest names is now found at its recorded path, whatever
its top-level directory and depth, so its lock and branch state are checked
like any other member's. A named member missing from disk is still a dangling
reference, and `rwv fetch` clones it back to that path.

### Breaking: `--json` prints one envelope whatever `-j` is

`rwv fetch`, `rwv update`, `rwv push`, `rwv sync` and `rwv sync-to` printed
one JSON envelope under `-j 1` and switched to NDJSON, one self-describing
record per line as each repo finished, under `-j N` with `N > 1`. `fetch` and
`update` default to `min(nproc, 8)` workers, so
`--json` without `-j` streamed on a multi-core machine and printed an envelope
on a single-core one. Each verb now prints its envelope under every `-j`, once
it is done, with its per-repo records sorted by repo path.

The stream is gone, with no flag to bring it back, and so are the eight schemas
that described its lines: `fetch-record.json`, `update-record.json`,
`push-record.json`, `sync-record.json`, `sync-to-record.json`,
`member-record.json`, `advance-record.json` and `placement-record.json`. A
record's `$schema` URL points into the `main` branch on GitHub, so once this
release is on `main` the URLs that earlier releases print on their NDJSON
lines stop resolving. To follow repos as they finish, run the command through
`rwv each` with `--joblog FILE`, one line per repo as it finishes, or
`--results DIR`, each repo's output and outcome. The `-j` defaults are
unchanged.

### `detached-off-ephemeral-branch` names a reattach that keeps HEAD's commits

A workweave checkout detached while its ephemeral branch exists was told to
run `git switch <branch>` whatever the two held. When HEAD carried commits the
branch lacked, as in a review workweave after a commit on the pull request's
tip, the switch left them on no branch, reachable only through the reflog. The
advice now depends on how HEAD stands against the branch, reported as
`ancestry` in `rwv doctor --json`: `git switch <branch>` where the branch
carries HEAD; `git switch <branch> && git merge --ff-only <HEAD>`, which
fast-forwards the branch, where HEAD carries the branch; and, where the two
have diverged, `git switch -c <new-branch>` to keep HEAD's commits on a branch
first, then a rebase onto the workweave's branch and a fast-forward of it.

`detached`, `blocked-detached-namespace` and `detached-off-ephemeral-branch` are
no longer reported while an operation owns the checkout's HEAD: an rwv
operation holding the workweave, or a rebase, merge, cherry-pick or bisect
stopped in the checkout. A `sync-to` parked on a member's rebase conflict drew
a `git switch` that git refuses mid-rebase, beside `stale-op-state`'s own
`--continue` and `rwv abort`.

### `rwv sync-to` refuses a source checkout that is on no branch

`rwv sync-to` already refused a target repo with a detached or unborn HEAD. It
now refuses the same state in the source: the project repo or any member repo of
the workweave being landed. The refusal is `head-not-on-branch`, raised before
anything changes, and it names each repo and the command that reattaches it
without leaving a commit on no branch. The command follows how a detached HEAD
stands against the workweave's branch, the same choice `rwv doctor` makes:
`git switch <branch>` where the branch carries HEAD; `git switch <branch>` then
`git merge --ff-only <HEAD>` where HEAD is ahead; and, where they have diverged,
`git switch -c <new-branch>`, a rebase onto the branch and a fast-forward of the
branch, which leaves the workweave on its own branch. Where the workweave's
branch is gone, `git switch -c <branch>` recreates it.

### `rwv lock` no longer refuses over untracked files

`rwv lock` refused with `dirty-checkout` when a member repo held only untracked
files, which blocked `rwv lock` and `rwv push` over a scratch file even though a
lock records HEAD and untracked files cannot change it. It now refuses only
tracked changes, the same rule `rwv sync-to` applies. `--dirty` still waives it.

### Breaking: a sub-kind two finding kinds carry is looked up as `<kind>/<sub-kind>`

`safe-to-fix` is a sub-kind of both `index-drift` and `working-tree-drift`, and
`docs/reference/doctor-findings.md` has an entry for each, with different
repairs. `rwv explain safe-to-fix` served the `index-drift`
entry, so the `working-tree-drift` one could not be reached. `rwv explain
<kind>/<sub-kind>` now serves a finding's sub-kind entry, as in `rwv explain
working-tree-drift/safe-to-fix`, or its kind's entry where one entry covers
every sub-kind of that kind. `rwv explain safe-to-fix` refuses with the new
token `ambiguous-explain-token` and lists the spelling for each kind. A
sub-kind only one kind carries still resolves on its own.

### Breaking: each line of `rwv doctor`'s text report names its finding

A refusal ends with a route line, `rwv explain <token>`. `rwv doctor`'s text
report printed only `[warning]` or `[error]`, so the token to pass to
`rwv explain` had to be read out of `rwv doctor --json`. Each line now opens
`[<severity>: <token>] <source>:`, as in
`[warning: working-tree-drift/safe-to-fix] core: …`. The token is the
finding's `kind`, or `<kind>/<sub-kind>` for a finding with a sub-kind, which
is the spelling `rwv explain` serves the finding's entry under. A script that
matched a line's `[warning] ` or `[error] ` prefix must match the bracket up
to its `:` instead.

### A refusal prints no Rust backtrace under `RUST_BACKTRACE`

With `RUST_BACKTRACE=1` exported, a refusal (`rwv abort` with no operation
in progress, for one) followed its message with a Rust stack backtrace of
twenty lines or more. A refusal now prints its message and its route line
and nothing else. An error that is not a refusal keeps the backtrace
`RUST_BACKTRACE` asks for.

### `rwv explain` points a plugin at its own `--help`

For a plugin found on `PATH`, `rwv explain <name>` points at
`rwv <name> --help` even when the name is a typo's distance from something
`rwv explain` serves, where before the suggestion took its place.

### A manifest that does not load is named wherever a verb skips it

`rwv prime` printed its context with no repository table and no warning when
the project's `rwv.toml` did not parse. It now prints `rwv status`'s
`skipping project` warning on stderr, and in its place in the context a note
that the manifest did not load, with the error naming the line. In a workweave
it reads the workweave's own `rwv.toml`, not the primary weave's.

`rwv status` in a workweave refused over such a manifest; it now skips the
project with the warning, as it does in the primary weave. `rwv status --json`
lists each skipped project under `unreadable_projects`, with its load error.

`rwv each` over such a project said the project had no repo outside role
`reference` and advised `--role reference`, which could not help. It now says
the manifest did not load.

### `rwv fetch` and `rwv sync` name a member's refusal

When a member fails with a refusal, such as `unresolvable-repo-source` for a
`url` no clone can use, `rwv fetch` prints `rwv explain <token>` after that
member's error line, and its `--json` record carries the token as `refusal`.
The run as a whole still ends with `partial-run-aborted`.

When `rwv sync` or `rwv sync-to` cannot create the checkout of a member the
source's lock names, it prints `rwv explain <token>` after the member's
`materialize failed` line instead of `skipped (not on disk)`, and `--json`
lists the member under `members` as `materialize-failed`, with the token as
`refusal` and the full `message`. The member was missing from `--json`
altogether. The op still parks.

### A refused `rwv add` names the order its cleanup works in

A refused add keeps the clone it made, and advised `rwv remove <path> --delete`
to remove it. That remove regenerates the project's files too, so it refused
for the same reason as the add, such as a malformed integration setting, until
the cause was fixed. The advice now says to fix the cause first, then re-run
the add or remove the clone.

### On Windows, `rwv explain` and `rwv prime` print LF line endings

The pages `rwv explain` and `rwv prime` print are built into the binary. The
Windows build was made from a checkout under Git for Windows' default
`core.autocrlf=true`, so it carried those pages with CRLF line endings while
the rest of rwv's output used LF. The repository's files now check out with LF
on every platform, so these commands print the same bytes everywhere.

### The documentation site publishes releases only, each at its own address

The site at https://cwalv.github.io/repoweave/ was rebuilt from the main branch
on every push, so it could describe behavior no installable release has. It is
now built from release tags alone, after each release. Every release's
documentation stays at `/vX.Y.Z/`, and every page has a selector for switching
versions. An address with no version in it, the site root included, opens the
same page in the highest stable release: `/tutorial.html` opens
`/vX.Y.Z/tutorial.html`. `/install.sh` is that release's installer.

### A `\` in a surfaced name is part of the name on Unix

A `static-files` entry or `[workweave] link` whose name holds a `\` was read
back from the weave root as though the `\` separated directories. `rwv doctor`
reported its link as undeclared, `rwv materialize --remove-undeclared-links`
removed it, and switching to another project left one in a subdirectory
behind. On Unix the link is now recognized under the name it was declared
with.

### A `\` in a checkout's directory name is part of the name on Unix

On Unix, `\` is an ordinary character in a filename, but the scan that finds
checkouts at member depth read a clone at `github/owner/a\b` as
`github/owner/a/b`, a directory that is not there, and read a name that is not
Unicode with a replacement character. A clone whose name no member path can
hold is now left out of the scan. The owned-digest ledger likewise recorded a
path dependency at `a\b` under the same key as one at `a/b`; each now has its
own.

### `rwv add --adopt` refuses a directory name no member path can spell

Adopting a clone whose path below the weave root passed through a directory
name holding a `\` refused with `backslash-in-repo-path`, whose advice is to
spell the path with `/`. A directory name that is not Unicode was read with a
replacement character, so the adopt looked for a clone that is not there and
refused with `no-clone-to-adopt`. Both now refuse with
`unspellable-directory-name`, which names the directory and which of the two it
is, and whose exit is to rename the directory and adopt the clone by its new
path. rwv does not pick the new name.

### `rwv sync-to <target> --retire` counts the target it landed into

A workweave landed into a target other than its recorded parent, by naming the
target, could not be retired that way. `rwv sync-to <target> --retire`
completed the landing, then refused with `unmerged-commits` because its delete
counted only the recorded parent and the primary as holding the work, and the
op stayed parked at the retire phase until `rwv abort`. The delete now also
counts the target the op has just synced into. A bare `rwv sync-to --retire`,
whose target is the recorded parent, behaves as before.

### `cargo-patch-shadowing` reads the project's own weave-level patches

`rwv doctor` read the weave-level `[patch]` tables for `cargo-patch-shadowing`
from `Cargo.toml` and `.cargo/config.toml` at the weave root, which are the
active project's files. For any other project the finding compared its members
against the active project's patches. It now reads `projects/<project>/`, and
`weave_config` names that file, as the derived-patch precheck already did.

### A `.rwv-active` that names no project refuses

A `.rwv-active` that was empty, unreadable, or held text that is not a project
name read as "no project selected", so a verb that takes its project from the
pointer acted on that guess. It now refuses with `unreadable-active-project`,
naming the file and the repair: `rwv activate <project>` replaces it, and
`rwv doctor --fix` removes it. `rwv doctor` reports it under the same token. A
bootstrap `rwv fetch <source>` into a directory holding one refuses before it
clones, where it used to activate over it. `rwv activate`, `abort`, `resolve`
and `-w` addressing no longer read the pointer at all, and a verb given
`--project` does not consult it.

### `rwv doctor` text names a commit by its 12-character abbreviation

`rwv doctor` and `rwv doctor --locked` printed full 40-character commit ids
where every other text surface prints the first 12 characters: the
`stale-lock` and `--locked` drift lines, `lock-sha-unreachable`, the
`branch-discipline` findings for a detached checkout or a leaked branch, and
the commits `--fix` names when it adopts or strands a branch. They now print
the abbreviation; a tag or branch name a lock pins is still printed in full.
`rwv doctor --json` keeps every full id.

### `rwv add --adopt` follows a symlink in the path it is given

The weave root a clone is adopted under, and the member path recorded for it,
come from where the path leads with its symlinks followed. A `..` after a
symlink used to be folded against the spelling, so `sym/../github/o/r` named
the weave's own `github/o/r` even when `sym` points elsewhere and the system
reads it as another directory's; it now names the clone the system does, and
refuses with `adopt-path-outside-weave` when that is outside the weave. A path
that reaches the weave through a symlinked spelling of its root is adopted
under that root rather than refused.

### Install hooks run the file `PATH` finds

On Windows a hook looked for `npm.cmd` or `pnpm.cmd` by name, so a tool
installed as an `.exe` (the standalone `pnpm` installer ships one) was reported
as `tool-missing` and its hook skipped. A hook now looks the tool up the way the
shell does, honoring `PATHEXT`, and runs the file it found, `.exe` or `.cmd`.
That file is also the one a relative `PATH` entry names from the directory you
ran `rwv` in: the hook used to read the entry again from the weave root, find
nothing, and fail the activation over an installed tool.

### Project and workweave names are checked where they arrive

`rwv fetch <source>` refuses a source whose repository name is not a legal
project name (`unrenderable-name` or `invalid-ref-name`) before it clones; it
used to create `projects/<name>` for a name `rwv activate` then refused. A
`.rwv-workweave-index` that records a name no workweave can have is reported
by `rwv doctor` as `unreadable-workweave-index`, naming the name; the entry
used to count as recorded while `-w` addressing and doctor's live-branch
checks passed over it. In `rwv status --json` and
`rwv doctor --json`, the schemas describe `role` as one of `owned`, `fork`,
`dependency` and `reference` rather than any string; the values are
unchanged.

### A path argument is absolute by the host's rule

A path given to `-C`, `rwv add --adopt`, `rwv add --new --param root=`,
`--params-json`, `rwv sync`, `rwv sync-to`, or `rwv workweave create --from`,
`--dir` or `set-container` is absolute when this host reads it as absolute, and
is otherwise read from the directory rwv runs in. `--param root=C:\x` on Linux
used to pass as absolute because it looked like a Windows path; it now names
`C:\x` under the directory rwv runs in, as any other relative path does. An
absolute Windows path in the verbatim spelling (`\\?\C:\x`) arrives as `C:\x`.
A refused `rwv add --adopt` names its re-run with the absolute path the argument
was read as.

### Every absolute path in `--json` is `/`-separated, and the schemas say so

On Windows, four `--json` paths reached the output in the host's spelling,
backslashes and all: a member's `absolute_path` in `rwv sync` and `rwv sync-to`,
the project repo's `absolute_path` in `rwv push`, the parent `path` in
`rwv status`, and the managed file's `path` in a `member-incompatibility` issue
from `rwv doctor`. They are now spelled as every other published path is:
absolute, `/`-separated on every platform. The published schemas describe each
such field as a `WirePath` with that spelling. Unix output is unchanged.

### Breaking: `canonical-holds-live-workweave-ref` names its workweave as `<project>--<name>`

In `rwv doctor --json`, a `branch-discipline` /
`canonical-holds-live-workweave-ref` finding carries `workweave`, the
`<project>--<name>` identity other findings carry under that key; it carried
`workweave_name` with the bare name, which two projects can share. The text
output names the workweave the same way.

### Breaking: a commit a doctor finding cannot name is `null`, not `""`

In `rwv doctor --json`, a `branch-discipline` / `detached` finding whose
pre-flat branch names no commit carries `legacy_branch.tip_sha: null`; it was
`""`. Every other `at_sha`, `branch_tip` and `tip_sha` is always a full commit
id. The published schemas describe a commit id as 40 lowercase hex digits (64
in a SHA-256 repository) rather than any string: in `doctor.json`, and for the
`tip` in `status.json`, whose values are unchanged.

### Abbreviated commit ids are 12 characters everywhere

A commit id abbreviated for reading was 7 characters in `rwv push`'s
lock-mismatch lines and `rwv lock --commit`'s message, 12 in `rwv status` and
most refusals, and whatever width git chose in the blocking commits `rwv sync`
and `rwv abort` list, the stopped commit a rebase conflict names, and `short`
in `rwv workweave log --json`. Every one is now the first 12 characters.
`rwv status` prints a lock entry pinned by name in full instead of cutting it
at 12 characters.

### A recorded tip that is not a commit id is refused where it is read

A tag or branch name in an in-flight op's recorded tips (`.rwv-op`) was read
as a tip, never matched the repo's HEAD, and made `rwv abort` report a
foreign-tip violation for a repo the op had moved. The record now fails to
load, naming the value, before any repo is classified. The health floor
record reads a malformed tip the way it reads any unparseable floor: as
absent.

### Breaking: `rwv workweave create --from <word>` names a workweave

`--from` now reads its source as `rwv sync` and `rwv sync-to` do: `primary`, a
bare workweave name of the project, or a path. A bare word used to name a
directory relative to where rwv ran, so `--from agent-7` reached `./agent-7`
rather than the workweave `agent-7`. It now forks from the workweave, and a bare
word that names no workweave refuses with `no-such-workweave`, saying to write
`./<dir>` for a directory. A path with a separator, a leading `.`, or an
absolute path still names a directory.

### `rwv doctor` reports a `url` no clone can use, and a relative remote

A member `url` that is neither a URL nor registry shorthand, such as a plain
path, is reported as `provenance` / `unresolvable-url`, an error naming the
`file://` spelling to write, before any clone of the member is attempted (see
"Breaking: a member `url` that is a plain path refuses every clone"). For a
member with no clone it is the only finding, with no `dangling-reference`
beside it: `rwv fetch` cannot clone the member until the `url` is rewritten.

A clone whose remote is a relative path is reported as `provenance` /
`relative-remote`, a warning naming the `git remote set-url` command that gives
it the absolute URL the manifest names. git reads a relative remote from each
checkout's own directory, and a member's workweave checkouts share the
canonical clone's remote, so the path reached a different remote from each; it
used to read as an `origin-url-mismatch`. `rwv add --adopt` refuses such a
clone with `no-remote-url`, where it recorded the path as the member's `url`.

### Breaking: a malformed `hide-dotfiles` stops materialize and the install hooks

A `hide-dotfiles` that is not a boolean in `[integrations.vscode-workspace]` was
reported by `rwv doctor` as `malformed-settings`, but `rwv materialize` and the
install hooks ran past it, unlike a malformed setting of any other integration.
They now refuse over it, naming the key, and change nothing, so a wrong-typed
setting stops the same verbs whichever integration it is in. Write
`hide-dotfiles = true` or `hide-dotfiles = false`.

### A member's URL names one remote however it is spelled

Two URLs for a member are the same when they name the same remote, with
registry shorthand read as the URL it resolves to. `rwv doctor` no longer
reports `origin-url-mismatch` for a member added as `github/acme/x` whose clone
records `https://github.com/acme/x.git`, and `rwv add https://github.com/acme/x`
or `rwv add github/acme/x --new` finishes that member where it refused with
`occupied-placement`. A `url` that resolves to no remote, such as a plain path,
raises no `origin-url-mismatch`; a clone of it refuses with
`unresolvable-repo-source`. The finding names an `origin` that is an absolute
path by its `file://` URL, the spelling `rwv.toml` takes.

### Breaking: the stale-generation advisory's `kind` is `derived-state-stale`

An entry of the `advisories` array in `rwv sync --json` and `rwv doctor --json`
has `kind` `derived-state-stale`, the name of the doctor finding it repeats; it
was `derived_state_stale`.

### Breaking: `rwv.toml` refuses a `version` that reads as a tag or commit id

`version` declares the branch a member tracks. A value that reads as a release
tag (`v2.0`, `v0.3.4-rc1`) or a commit id (seven or more hex digits) used to
load, and `rwv fetch`, `rwv update` and `rwv push` each refused that member
when they reached it. The manifest now fails to parse at that line, naming the
value. `rwv add` refuses with `version-is-a-pin` when the branch it would
record is so named — the remote's default branch, or with `--new` the branch
the new repo is on — where it used to write it.

### Breaking: a `go-version` that is not a string is reported, not ignored

A `go-version` of the wrong type in `[integrations.go-work]`, such as
`go-version = 1.22` (a number), was read as if the key were absent, so `go.work`
was seeded from the members' `go` directives with no finding. It is now a
`malformed-settings` finding from `rwv doctor`, as a wrong-typed setting of
`cargo-workspace`, `static-files` and `vscode-workspace` already was, and
`go.work` is not authored while it stands: `rwv materialize` and `rwv activate`
refuse, naming the key. Write `go-version = "1.22"`.

### Breaking: `rwv status --json` spells the relation `no-lock`

A repo with no `rwv.lock` entry has `relation` `no-lock` in `rwv status --json`,
the spelling the table and the docs already used; it was `no_lock`.

### Breaking: a member `url` that is a plain path refuses every clone

A member `url` in `rwv.toml` written as a plain path, such as
`url = "/srv/repos/alpha.git"`, was handed to git, so `rwv fetch` and `rwv sync`
cloned from it. Every clone of such a member now refuses with
`unresolvable-repo-source`: a plain path does not say whether it names a remote
or a clone on disk, and `rwv add` already refused one. Write it as a URL,
`file:///srv/repos/alpha.git` for a local remote. `rwv doctor` reports each
affected member as `provenance` / `unresolvable-url`, naming the `file://`
spelling. `rwv add` never records a plain path, so only a hand-written `url`
is affected.

### Breaking: `enabled` must be `true` or `false`

An `enabled` in an `[integrations.<name>]` table that is not a boolean, such as
`enabled = "false"`, used to be read as if the key were absent, so an
integration written off that way kept running at its default. It now fails the
manifest load like any other malformed key: every verb that reads the manifest
refuses it, naming the key, the table and the line, and `rwv doctor` reports the
project as `unparseable-project`. `rwv status` and `rwv prime` skip the project
with a warning instead. Write `enabled = true` or `enabled = false`.

### Windows: paths carry no `\\?\` prefix, a weave on a network share included

A path rwv resolves on Windows — a weave root, a workweave, a `-C` directory —
is spelled `C:\…`, or `\\server\share\…` for a weave on a network share or a
mapped drive, in refusals, error messages, `--json` and `file://` URLs. An error
message could spell one `\\?\C:\…`, and a weave on a share showed
`\\?\UNC\server\share\…` in operator text and `//?/UNC/…` on `--json`, minted
a `file://` URL git could not clone, and handed git a path it refused. A clone
whose `origin` is recorded as a `\\?\` path now compares equal to the same path
spelled plain. A path with no plain spelling — longer than 260 characters, or
naming a reserved device such as `CON` — keeps the prefix. A member or project
under the root is spelled with `\` throughout, `C:\w\github\org\repo`, never
`C:\w\github/org/repo`, and so is a surfaced file such as `gita/repos.csv`, in
operator text and in the symlink target surfacing writes. A workweave marker,
workweave index or in-progress operation record written by an earlier rwv in
the `\\?\` spelling is read as the plain spelling, with no migration step.

### A recorded path names its directory in any spelling

Workweave markers, workweave indexes and in-progress operation records hold
each path resolved, and resolve it again when read, so a record written through
a symlinked spelling of a directory — macOS's `/var` for `/private/var`, a
symlinked weave root — matches that directory wherever rwv compares it.

### `rwv --version` leads with the release version on every build

A binary built inside a git checkout reported the checkout's `git describe` as
its version (`rwv v0.24.0-46-gae23167`, `rwv v0.24.0` at a release tag, a bare
commit id where no tag was reachable), while the same source built from an
archive reported `rwv 0.24.0`. The plugin envelope's `RWV_VERSION`, documented
as semver, and the version a clean `rwv doctor --all` records in the health
floor carried the describe string too. All three are now the release version
from `Cargo.toml` (`0.24.0`) on every build. A build inside a git checkout
prints its `git describe` after the version, in parentheses, as build
information: `rwv 0.24.0 (v0.24.0-46-gae23167)`. `rwv explain` opens its pages
with the same line.

A health-floor record whose version is not semver, as an earlier build wrote
when it was built from a git checkout (`v0.24.0`), reads as no record, and the
next clean `rwv doctor --all` writes a new one.

### Breaking: `rwv doctor` names a workweave by its project and name

A workweave name is unique only within its project. Every `rwv doctor --json`
finding that carries a `workweave` field now writes it as `<project>--<name>`,
the spelling `resolution.workweave` uses, where it wrote the bare name. Each
such finding's `absolute_path` lies in that workweave: with same-named
workweaves in two projects, a finding in one was placed in the other's
directory, at a path that need not exist. The text report and `--fix` name the
workweave the same way, and so do `rwv workweave delete` and `rwv sync-to
--retire` when they re-point a child workweave.

### `rwv prime` lists the integrations that run

The Integrations section of `rwv prime` named every `[integrations.<name>]`
table whose `enabled` key was not `false`, so a table without the key listed
`gita`, `pnpm-workspaces` or `static-files`, which stay off until `enabled =
true`, and an integration that runs by default was missing unless its table was
written. It now lists exactly the integrations that run for the project: those
with `enabled = true`, and those that run by default and have no `enabled =
false`.

### A member added by registry shorthand clones on every machine

`rwv add github/acme/x` records `url = "github/acme/x"` as typed and clones
from the URL the registry resolves it to, but every later clone of that member
handed git the shorthand and failed with `repository 'github/acme/x' does not
exist`: `rwv fetch` on a collaborator's machine, or after the clone was
removed, and `rwv sync` bringing the member into a weave without it. Every
clone now resolves a member's `url` through the built-in registries the way
`rwv add` does, and `rwv fetch` names the URL it clones from.

An SCP-style URL on a host with no built-in registry
(`git@git.example.com:org/repo`) reads as a URL, not as `owner/repo`
shorthand, so `rwv fetch` and `rwv init --adopt` clone it as written rather
than a GitHub URL built from it.

### Breaking: relative path arguments are read from the directory rwv runs in

A relative path on the command line names the place it names in your shell, or
under `-C`/`-w`, in that directory. That holds for `rwv sync <source>`, `rwv
sync-to <target>`, `rwv workweave create --from`/`--dir`, `rwv workweave
set-container`, `rwv add --adopt <path>` and `rwv add --new --param root=<dir>`;
each used to read a relative path from the weave root, and `--param root`
refused one. `rwv remove <path>` and `rwv role <repo>` take a member as
`rwv.toml` lists it, not a filesystem path, and are unchanged.

`rwv add --adopt <path>` names the member by where the path lands: under the
primary weave root or under the workweave you run it from, the clone it
registers is the primary's at that member path. A path under neither refuses
with `adopt-path-outside-weave`; a clone of its own inside the workweave, at a
path where the primary has a different one, refuses with
`foreign-clone-in-workweave`, naming both.

### The install script needs `xz` only with GNU tar

`curl -fsSL https://cwalv.github.io/repoweave/install.sh | sh` refused on a Mac
with no `xz` on `PATH`, though macOS's tar unpacks the archive itself. It now
asks for `xz` only where `tar` is GNU tar, which hands the archive to it.

### Plugins start in the directory rwv runs in

A plugin starts in the `-C` directory, the `-w` workweave, or else the
directory rwv was run from, and on Unix its `PWD` names that directory, so a
relative argument means to a plugin what it means to a core verb. A plugin
found through a relative `PATH` entry still runs. `rwv each --results` and
`--joblog` with a relative path write under that directory.

### Member checkouts have their submodules

Every way rwv creates a member checkout (`rwv workweave create`, `rwv fetch`,
`rwv add`, `rwv sync`, `rwv sync-to`, `rwv doctor --fix`) checks out its
submodules, nested ones included, from what the canonical clone already holds,
never from the network, and places their files by reflink where the filesystem
supports it.

The network verbs fill the canonical clone. `rwv add` and `rwv fetch` check out
every submodule whose directory in the canonical clone is empty, nested ones
included, from its upstream remote, and fetch into a copy the canonical clone
already holds any commit one of the member's checkouts records that it lacks,
without moving that copy's checkout. So the primary's own checkout of a member
has its submodules too, and a canonical clone made by an earlier release gets
them on the next `rwv fetch`. A submodule that cannot be fetched is a warning.

A submodule whose recorded commit the canonical clone lacks stays empty, and
`rwv doctor` reports `uninitialized-submodule`, from the primary and now from
inside a workweave too, with a `sub_kind`: `fetched` (`--fix` checks it out
locally) or `unfetched` (`rwv fetch --repo <path>` run in that workweave
fetches it and checks it out). `rwv workweave create` names the same command,
and the new workweave to run it in, when it leaves a member's submodules
empty. `submodules = "skip"` on
a `[repositories."<path>"]` entry leaves a member's submodules empty, unfetched
and unreported, and git's own `submodule.<name>.update = none` does the same
for one submodule.

### Breaking: unknown keys in a `[repositories]` entry are refused

A key a `[repositories."<path>"]` entry does not define fails to load on every
verb that reads the manifest, naming the key, the way an unknown top-level key
does. It used to be ignored, so a misspelled `submodules` would have changed
nothing.

### `rwv add` refuses something other than a clone at the placement

A directory that is not a clone, empty or not, or a file at the placement
`rwv add` would use refuses with `non-clone-at-placement`, naming the placement,
before anything is cloned or written. It used to fail with a low-level VCS
error and no refusal name. `rwv add --adopt` refuses the same way when the
workweave's placement holds one.

### `rwv add --adopt` names the right repair for a remote with no branch

When the clone's `origin/HEAD` is unset, the refusal tells a clone that has
never fetched to `git fetch origin` first, then names `git remote set-head
origin -a` if the remote has a branch and the first push if it has none.

### `rwv workweave delete` leaves nothing behind for checkouts the manifest does not list

A checkout at member depth that the manifest does not name is checked and
cleaned up like a member: delete refuses when it hosts another directory's
worktree, unregisters its worktree, and retires the branch rwv made for it. A
member a workweave added and that workweave's deletion no longer leaves the
primary unable to `rwv remove <path> --delete` it.

### `rwv doctor --json` reports `safe_to_fix` as what `--fix` will do

`safe_to_fix` is `true` only for a finding `--fix` acts on. `config-rejected`
and `tool-missing` findings used to say `true` though `--fix` never repairs
them.

### `rwv lock --commit` names a dropped repo

A lock commit that drops a member's entry says so in its subject (`lock: drop
<path>`, or `lock: drop N repos`) and lists each dropped entry in its body.

### `rwv each` ships with rwv

`rwv each` runs a command in every repo of the checkout you are in, in
parallel: `rwv each --role fork -- git checkout -b feat/x`. It is a plugin,
`rwv-each`, installed beside `rwv`. With no `--role` or `--repo` it runs in
every repo except reference repos; output lines are prefixed with their repo
(`--group` holds each repo's output until it finishes); every repo runs even
after one fails, and a summary names the failures; the exit status is 0 only if
every repo succeeded. A bare command name is found on `PATH` once, before any
repo runs, and every repo runs that program. `--json`, `--fail-fast`,
`--dry-run`, `--shell`, `--timeout`, `--joblog`, `--results` and `--progress`
are described in the `rwv each` reference. Ctrl-C and `--timeout` end a
command's whole process tree, including anything the command left running when
it exited. `--joblog` and `--results` refuse `-`, since stdout carries the
commands' output; `./-` names a file called `-`. Under `--json` it prints one
envelope once every repo is done, whatever `-j` is, with its records sorted by
repo path. At a primary with no project selected it refuses with "no project
resolved" and names `rwv activate <project>`; over a project whose `rwv.toml`
does not load it says the manifest did not load. `rwv explain each` serves
its page, and the `rwv explain` index lists it.

### Every release channel installs `rwv-each` beside `rwv`, and no longer `generate-explain`

The release archives, the Homebrew formula, the PyPI wheels, the install script
and `cargo install --git https://github.com/cwalv/repoweave` all carry `rwv-each` next to `rwv`. Earlier
archives, formulae and crates also installed `generate-explain`, a tool that
regenerates this repository's own documentation; it is no longer shipped.
After upgrading by hand, `rm` any `generate-explain` an earlier install left
beside `rwv`.

If you wrote your own `rwv-each`, as the v0.23.0 and v0.24.0 docs showed at
`~/.local/bin/rwv-each`, rename it to another verb before upgrading (for
example `rwv-myeach`, run as `rwv myeach`). `pip install` and a hand copy from
a release archive replace it without a word. The install script, `uv tool install` and `cargo install` refuse and
install nothing; Homebrew installs into its own prefix. A copy left earlier on
`PATH` shadows the bundled plugin; `rwv doctor --json` marks it in `plugins`.

The install script never replaces a file at `rwv` or `rwv-each` that is not a
repoweave binary: it refuses before downloading, names the file, and installs
nothing. It decides by reading the file, never by running it.
`VERSION=` pins of a release before 0.25.0, which ships no `rwv-each`, refuse
before installing anything and print that release's own installer,
`https://cwalv.github.io/repoweave/v<VERSION>/install.sh`.

`cargo install --git https://github.com/cwalv/repoweave` works as written. In
v0.24.0 it stopped at "multiple packages with binaries found", because a test
fixture crate in the repository counted as a second package.

### rwv waits for a plugin through Ctrl-C

A Ctrl-C while a plugin runs no longer ends `rwv` ahead of the plugin. `rwv`
waits for the plugin to exit and reports the plugin's own exit status, so a
plugin that winds down on an interrupt is not cut off from the terminal and
its status is the one the shell sees.

### `ff-impossible` and `rebase-failed` always carry a `cause`

In `rwv sync --json` and `rwv sync-to --json`, a failed outcome whose
`failure.kind` is `ff-impossible` or `rebase-failed` always has
`failure.cause`, and the published schemas list it as required for those two
kinds. A consumer can read `failure.cause.kind` on them without an absence
check. `head-unreadable` still omits `cause` when it has none.

### Error messages keep their causes

Messages that relay an underlying failure now print its whole cause chain
rather than only its outermost line, so a failure reported by `rwv doctor
--fix`, an ownership-receipt warning from a workweave verb, or an integration
hook names what actually went wrong beneath the step that failed.

### `rwv status` takes `--role` and `--repo`

`rwv status` accepts the selector flags `fetch`, `update` and `push` take:
`--role <role>` and `--repo <selector>` (exact path, `re:<pat>`, or
`glob:<pat>`), repeatable and combined as a union. They narrow both the table
and the `--json` `repos` array. A filter that matches no repo reports nothing
and exits 0.

## 0.24.0

### Breaking: `rwv add <path>` no longer adopts a clone

An argument that is neither a URL nor registry shorthand reads as a path, which
could name a remote to clone from or a clone to register, so `rwv add` refuses
it with `unresolvable-repo-source` and names both spellings: `rwv add
file:///abs/path` clones from a local remote, and the new `rwv add --adopt
<path>` registers the clone already at that path under its origin URL.
`rwv fetch <plain path>` refuses the same way, naming `file://` and
`rwv fetch --project <name>`.

`rwv add <url-or-shorthand>` that finds a clone of another repo already at the
placement refuses with `foreign-clone-at-placement`, naming `--adopt`. It used
to register that clone under the URL you typed. A clone of the same repo is
registered as before; a `file://` URL and the path it names, drive-letter or UNC
on Windows, count as the same repo.

### Breaking: unknown integrations and settings keys in `rwv.toml` are refused

An `[integrations.<name>]` table whose name is not a built-in integration, or
that carries a key its integration does not read, fails to load on every verb
that reads the manifest, the way an unknown top-level key does. The error names
the line, the accepted names or keys, and the nearest one when one is close:
`hide-dotfile` gets "did you mean `hide-dotfiles`?". Such a table or key used to
be ignored. An unknown key inside
`[integrations.cargo-workspace.members."<repo>"]` is reported as
`malformed-settings`.

### Breaking: `rwv workweave create` runs the install hooks

A new workweave runs its integrations' install hooks (`npm install`, `uv sync`,
`cargo fetch`) as part of create, so it needs no separate `rwv materialize`.
`--no-materialize` skips them. A hook that fails once the workweave exists
leaves the workweave in place and exits 1, naming `rwv materialize` inside it;
under `--hook-mode` and `--claude-hook` the same failure is a warning and create
exits 0. A failure before the hooks still rolls the workweave back.

### Breaking: writing verbs refuse to act from another project's directory

At a primary weave root, a writing verb run from inside `projects/<other>/`
while `.rwv-active` selects a different project refuses with
`cwd-in-inactive-project` instead of writing into the active project. The
message names `--project <other>`, `--project <active>` and `rwv activate
<other>`. The verbs are `add`, `remove`, `role`, `lock`, `update`, `push`,
`sync`, `sync-to`, `doctor --fix` and `fetch` with no source. `rwv status`
still warns and proceeds.

### Breaking: `rwv push` refuses uncommitted project state

`rwv push` publishes the project repo's last commit, so it refuses with
`dirty-checkout` while the project repo has a staged or unstaged change to a
tracked file, or holds an `rwv.toml` or `rwv.lock` it has never committed. It
refuses before any network call, under `--dry-run` too, and names
`rwv lock --commit`, `rwv update --commit` and a `git commit` in the project
repo. An `rwv update` without `--commit` followed by `rwv push` used to publish
the old lock.

### Breaking: `--commit` carries a changed `rwv.toml`

`rwv lock --commit` and `rwv update --commit` stage `rwv.toml` with the lock
when it is modified or has never been committed. `lock --commit` used to refuse
a modified `rwv.toml` and leave an untracked one out. The generated commit
message names `rwv.toml` when it is carried, and the new `-m, --message`
replaces that message on both verbs. A change to any other file still refuses
with `dirty-checkout`.

### Breaking: `rwv sync` and `rwv sync-to` exit 1 when a prune is refused

When replay cannot prune a member checkout the replayed manifest no longer
names, because it holds uncommitted work, commits no other clone has, or a
store something else claims, the op still runs to completion and clears its
state, then exits 1 with an error listing the checkouts left on disk. It used
to exit 0. The `--json` envelopes gain `complete`, true when the op ran its
last phase. `rwv sync-to --retire` refuses with `retire-unpruned-checkout`
instead of deleting the workweave with that checkout's work in it: remove the
checkout, then run `rwv sync-to --continue`.

### Breaking: every workweave member is a worktree

A `reference` member of a workweave is a worktree of the canonical clone on the
workweave's branch, like every other member, not a symlink to the canonical
clone. A workweave still holding a symlinked member is unmigrated: the verbs
that walk its members refuse with `workweave-drift`, naming
`rwv -C <workweave> doctor --fix`, which replaces the link with a worktree.
`rwv workweave create --worktree-references` is gone.

### Breaking: `reference` members are read-only

A `reference` member's tracked files carry no write bit, in the primary weave
and in every workweave; every other member's are writable by their owner. On
Windows the read-only attribute stands in for the write bits. Every verb that
writes member files sets their permissions as it goes, and `rwv doctor` reports
a member whose files disagree with its role as `member-permissions`, which
`--fix` repairs. An existing weave's `reference` members report
`writable-reference` until `rwv doctor --fix` sets their permissions.

### Breaking: `missing-role` leaves doctor's finding vocabulary

Nothing raised it: an entry with no `role` fails to parse and is reported as
`unparseable-project`. `rwv doctor --kind missing-role` refuses with
`unknown-finding-kind`, and the kind is gone from `doctor.json`.

### Breaking: the `[lock]` table is gone from `rwv.toml`

`[lock]` and its `forgo-tag-names` key are removed; `rwv.lock` always records
commit ids. An `rwv.toml` still carrying the table fails to load with an error
saying the table was retired. Delete it.

### Breaking: `rwv doctor`'s exit code treats text and `--json` alike

Without `--kind`, `rwv doctor --json` exits non-zero only when a finding —
violation or integration issue — is error-severity, matching the text report.
It used to exit 1 on any violation, warnings included, so a weave whose only
finding was a warning such as `missing-merge-driver-config` failed `--json`
while the text report exited 0.

With `--kind`, a finding the filter admits exits non-zero regardless of
severity, in both modes — `rwv doctor --kind tool-missing` included. The text
report used to ignore `--kind` for its exit code and apply the error-only rule
even under a filter that matched a warning.

### Added

- `rwv role <repo> <role>` changes a member's role in the active project,
  regenerates the integrations' files and sets the member's file permissions
  for the new role. A change to `reference` refuses while the member has
  uncommitted changes.
- `rwv add --adopt <path>` registers the clone at `<path>` under the weave root,
  recording its configured origin URL. A path holding no clone refuses with
  `no-clone-to-adopt`.
- `rwv add --new` creates through the registry its address names. A
  `local/<owner>/<repo>` creation takes `--param root=<dir>`, an absolute
  directory outside the weave, makes a bare upstream there and clones the member
  from it, so `origin` is real from the start. `--params-json` passes the
  parameters as one JSON object. A creation whose clone takes a detached HEAD
  from an upstream already under the root refuses, naming that upstream and the
  `git -C <upstream> symbolic-ref HEAD refs/heads/<branch>` that repairs it. New
  refusals: `missing-creation-param`, `unusable-creation-param`,
  `occupied-placement` and `provider-cannot-mint-url`.
- `--no-materialize` on `rwv add`, `remove`, `role`, `update`,
  `workweave create`, `fetch` and `init --adopt` skips the install hooks;
  `rwv materialize` runs them later.
- Verbs say what they skipped. A `[skipped] core:` line names each side effect a
  run left undone (install hooks, integration files, weave-root links,
  activation), why, and the verb that performs it. `rwv fetch --json` and
  `rwv update --json` carry the same records in a `skipped` array.
- `rwv fetch --project <name>` fetches the members of a project other than the
  active one, in place, without changing `.rwv-active`.
- `rwv lock -m` and `rwv update -m` set the message of the `--commit` commit.
- `rwv doctor --fix` replaces a full clone standing in a workweave
  (`clone-topology` / `standalone-in-workweave`) with a worktree of the
  canonical clone. It changes nothing while the clone holds commits, files or
  worktrees the canonical clone lacks, and lists each one: for ignored files it
  names `git clean -X -d -n` and `git clean -X -d -f`, and when the canonical
  clone is missing it names `rwv fetch --project <project>` with the
  workweave's project.
- `rwv doctor --kind` accepts integration issue kinds such as `tool-missing` and
  `managed-file-drift`, so `rwv doctor --kind tool-missing` fails a CI job whose
  install hooks could not run.
- Member files are shared between workspaces of the same repo. A new worktree's
  tracked files are cloned by reflink from another workspace wherever the
  filesystem supports it, and written by git elsewhere; on Linux a `reference`
  member's read-only files can be hard-linked instead. Verbs that place files
  report `N reflinked, N hardlinked, N written` per checkout, and the `--json`
  output of `rwv fetch`, `update`, `sync` and `sync-to` lists a `placements`
  record per checkout.
- A `static-files` entry can read the primary's copy:
  `{ path = ".tracker", from = "primary" }` links every workweave to the primary
  weave's `projects/<project>/<path>`, so state that every workweave shares has
  one copy.
- New doctor findings:
  - `unknown-segment-clone`: a repo under a top-level directory that no
    registry and no manifest names, build output under `node_modules/` and
    `target/` excepted. It names `rwv add --adopt` with the path the clone's
    origin URL places it at, moving it there first.
  - `placement-disagreement`: an `owned` or `dependency` member's manifest
    path that its own URL does not derive to. It names moving the checkout to
    the path its URL places at, unless it is already there, re-keying the
    entry in `rwv.toml`, and `rwv lock`.
  - `lock-pinned-by-name`: a lock entry holding a tag or branch name, which
    `rwv status --json` also marks as `lock_pinned_by_name`.
  - `workweave-drift` sub-kinds for a member a workweave lacks or still holds
    as a symlink, and `extra` for a checkout a member removed by hand left
    behind.
  - `member-permissions`, and `role-disagreement`, a canonical clone the
    projects listing it disagree on.
- `rwv doctor` checks gita: a missing or stale `repos.csv` or `groups.csv`
  reports `managed-file-missing` or `managed-file-drift`, and `rwv doctor --fix`
  writes them.
- `rwv sync` and `rwv sync-to` report the members replay kept, pruned or could
  not prune in a `members` array; under `-j N` they stream as `member-record`
  lines, and `sync-to` streams each target advance as an `advance-record` line.

### Changed

- `rwv fetch` with no source, no project active and exactly one project in the
  weave activates that project after fetching it. A first `rwv fetch --frozen
  <source>`, or one filtered by `--role` or `--repo`, activates the project it
  creates, as an unfiltered one does.
- A hook whose tool is not on `PATH` is a `tool-missing` warning naming the tool
  and `rwv materialize`, not a failure, and the other integrations' hooks still
  run. A tool that runs and fails is still an error.
- Install tools' output goes to stderr, so the stdout of `--json` and
  `--hook-mode` stays machine-readable while hooks run.
- cargo-workspace's `rustc-wrapper` key is fitted at every materialization
  (`materialize`, `activate`, a fetch's first activation and `workweave
  create`): written where the wrapper is on `PATH`, removed where it is not.
- `rwv workweave create --capture-dirty` moves the captured `rwv.toml` and
  `rwv.lock` edits: once the workweave exists, the source's copies go back to
  their committed versions, so a later `rwv sync-to` from the workweave does not
  refuse on them. Other uncommitted files stay in the source.
- `rwv workweave create` copies the untracked files an enabled integration
  manages, such as a gitignored `.cargo/config.toml`, from the source into the
  new workweave.
- Replay prunes only the members the source dropped. A member added on this side
  that the source has not seen is kept, with a line saying so; it used to be
  pruned during its own landing. Pruning runs after every member repo has
  replayed, so a parked op removes nothing.
- Surfacing is all-or-nothing: an occupant at any link path refuses with every
  occupant named, a file standing where a directory belongs included, and no
  link changed. An intent verb whose regeneration fails before the install hooks
  puts `rwv.toml` and every file it rewrote back, and the error says so.
- A lock file an ecosystem tool wrote as a real file at the weave root, past its
  link, is taken into the project by `add`, `remove`, `update`, `materialize`
  and `doctor --fix` when the project's copy is absent, identical, at the
  generation rwv recorded, or committed and clean. Otherwise both copies are
  named and left alone, and `rwv activate` refuses to switch projects over it
  with `conflicting-root-write`.
- Re-running `rwv add` for an entry `rwv.toml` already names finishes it: it
  clones a missing canonical clone, creates the workweave's worktree and
  regenerates. A URL naming a different repo refuses with `occupied-placement`,
  naming `rwv remove <path> --delete`: in a workweave whose clone is on disk,
  there and then in the primary weave.
- `rwv remove <path>` finishes an entry already removed from `rwv.toml` by hand
  while this workspace still holds its checkout. `--delete` removes the checkout
  in the workspace the command runs in, the canonical clone at the primary weave
  or the worktree in a workweave, after the guards that refuse uncommitted
  changes, commits no other clone reaches and a store something else claims.
  In a workweave it also deletes the branch the workweave was given in the
  canonical clone, unless that branch holds commits the clone's checkout lacks.
  Its refusals name `rwv remove`, not `rwv sync`.
- A refused `rwv add --new` removes the bare upstream, member and directories it
  created, and says so. A refused `rwv add` names the clone or worktree it keeps
  for a re-run, with the command that removes it: in a workweave,
  `rwv remove <path> --delete` there for its worktree and then in the primary
  weave for its clone.
- `rwv add` reports `member-incompatibility` when the member it adds needs more
  than the workspace file pins, as `rwv update` does.
- rwv refuses to write a managed file whose generated content does not parse
  back, leaving the file as it was. The refusal arrives as an integration error.
- A sync whose op-start relock cannot commit refuses before any work and
  restores `rwv.lock`.
- A verb waits up to 10 seconds, not 2, for another rwv to release the workweave
  index or the owned-digest ledger before refusing with `state-claim-held`.
- `rwv abort` labels the lines for the op's other workspace `[source]` or
  `[target]`, and its help summary says it rolls back every workspace the op
  touched.
- A refused prune's remedy reads "then remove the checkout by hand" in place of
  "re-run sync".
- `rwv fetch <source>` with another project active names `rwv activate
  <fetched>` when it skips the activation.
- `rwv explain` opens every page with `rwv <version>`, the line `rwv --version`
  prints, and the committed explain pages carry no version stamp.
- A weave root is a directory holding `projects/`. A directory holding only
  registry directories such as `github/` no longer resolves as one.
- Help text and messages say "member repo" and "weave root" throughout, in
  American spelling.

### Fixed

- A `no-remote-default-branch` refusal names a repair that works. `rwv push` and
  `rwv add --adopt` name `git fetch origin && git remote set-head origin -a`,
  no longer offering "push once with an explicit branch", which is what leaves
  `origin/HEAD` unset, and `rwv add --adopt` names itself as the re-run.
  `rwv add <url>` names the repair for its case, in the clone it keeps: for a
  remote with no branch yet, commit there, push the branch and record it with
  `git remote set-head origin <branch>`; for a remote whose HEAD names none of
  its branches, check out one of those it lists and record it the same way. It
  named `git remote set-head origin -a`, which fails in both.
- The lock-state-mismatch hint, and the `rwv explain push` page, name
  `rwv lock --commit` or `git reset --keep <lock commit>` in place of a
  `git checkout` of the lock commit, which detaches HEAD and is refused next.
- `rwv doctor --locked` names `rwv fetch` with no source for a member missing on
  disk, and a verb that refuses `missing-canonical-clone` for a workweave
  member names `rwv fetch --project <project>` with the workweave's project, run
  at the primary weave. Both named `rwv sync`, which takes a source.
- The `store-still-claimed` refusal over live worktrees names
  `rwv workweave <project> delete <name>`, the spelling the CLI accepts. It
  used to drop the project, which the CLI rejects.
- `rwv lock`'s detached-HEAD warning says a later `rwv fetch` attaches a
  branch at the pin. It used to say fetch would materialize the member
  detached, which is the opposite of what `rwv fetch` does.
- `rwv init <name> --provider <registry>/<owner>` refused as
  `malformed-provider`, `unknown-registry` or `provider-cannot-mint-url`
  creates nothing, so the plain `rwv init <name>` the refusal names succeeds. It
  used to leave the project directory behind, and the retry refused as
  `project-dir-occupied`.
- `rwv fetch <source>` refused as `project-dir-occupied` names
  `rwv fetch --project <name>` for the project already there, and an empty
  directory to fetch the other one into. It suggested a scoped project path,
  which no `rwv fetch` spelling can request.
- `tracked-index` names `git -C <project dir> rm --cached .rwv-workweave-index`
  and committing the removal, and says the index needs no `.gitignore` entry,
  since rwv excludes it through the project repo's `.git/info/exclude`. It
  named `git rm --cached <absolute path>`, which fails outside the project
  repo, and adding the index to `.gitignore`.
- A workweave checkout detached while its ephemeral branch exists, such as a
  review workweave holding a pull request's tip, reports
  `branch-discipline` / `detached-off-ephemeral-branch`. It names the
  `git switch <branch>` that reattaches it, and whether that moves the working
  tree. It reported `detached`, offering `--adopt-detached-checkouts`, which
  refuses to mint a branch that already exists; that flag now leaves such a
  checkout alone.
- `rwv remove --delete` regenerates the integration files as they stand once the
  checkout is gone, so the `.code-workspace` excludes name no deleted path and
  doctor reports no drift.
- `rwv workweave delete` weighs every checkout under the workweave, including
  ones no manifest member names, before removing it: uncommitted work refuses
  with `uncommitted-work` and commits no baseline holds with `unmerged-commits`,
  each listed as "(not a manifest member)". `create --replace-existing` and
  `sync-to --retire` cover the same checkouts. They used to be deleted
  unweighed.
- `rwv abort` run from the target of a parked `sync-to` restores both
  workspaces, as it does from the workweave. It used to refuse the workweave's
  repos as `foreign-tip`.
- `rwv sync-to` into a workweave that lacks a member its lock pins creates the
  member there, instead of parking in replay.
- A claim on the workweave index or the owned-digest ledger that rwv cannot
  delete when it is done is retried, and if the delete keeps failing the verb
  fails with an error naming the claim file to delete, even when its own work
  succeeded. The file used to stay behind silently, and every later write
  refused on it.
- `rwv materialize` refuses up front, changing nothing, while an enabled
  integration's settings block is malformed. It used to drop owned-file
  attestations before refusing at the hooks. `rwv doctor` reports such a block
  once, and stops reporting the integration's own weave-root links as undeclared
  while it is malformed.
- `workspace-package = true` under `[integrations.cargo-workspace]` writes a
  `Cargo.toml` cargo can parse; the marker comment sits on its own line above
  `[workspace.package]`.
- The gita integration writes `repos.csv` and `groups.csv` in the headerless
  format gita reads, so `gita ll <role>` and `gita super <role>` work with
  `GITA_PROJECT_HOME` set to the weave root. On Windows each `repos.csv` path is
  spelled the way gita spells it, backslash-separated with no `\\?\` verbatim
  prefix. Files in the old format report `managed-file-drift` until
  regenerated.
- Disabling cargo-workspace and running `rwv materialize` removes rwv's entries
  from the project's `.cargo/config.toml`, the weave-root `.cargo/config.toml`
  link, and the weave-root `.cargo/` when that leaves it empty.
- cargo-workspace derives a `[patch]` entry wherever cargo's own semver rules
  accept the in-weave version. A plain requirement such as `2.4.0` against an
  in-weave `2.8.3` used to be skipped with a warning. The
  `# excluded: <path> (opted out)` comment is written again.
- go-work reports `member-incompatibility` only where Go enforces it (a member
  requiring go 1.21 or newer), and no longer doubles its marker comment when a
  second module joins a `use (...)` block.
- `rwv fetch <source>` sets the `rwv-ours` merge driver in the cloned project
  repo when its `.gitattributes` assigns it to `rwv.lock`.
- `rwv add github/<owner>/<repo>` for a repo not yet cloned clones from the URL
  the registry resolves, instead of passing the shorthand to git.
- `origin-url-mismatch` compares against the remote's configured URL, so a
  `url.<base>.insteadOf` rewrite no longer reports a mismatch.
- Clone-URL comparison decodes a percent-encoded `file://` URL, so a remote
  whose path holds a space no longer reads as a different repo.
- On Windows, a drive-letter path in either separator, or a UNC path, names the
  same remote as the `file://` URL for it, so `rwv doctor` no longer reports
  `origin-url-mismatch` for a clone whose origin records the remote's path
  while `rwv.toml` names it by URL. On every platform, a
  `file://server/share/…` URL no longer matches `https://server/share/…`.
- On Windows, the paths `rwv add` and `rwv remove` print carry no `\\?\`
  verbatim prefix. Unix output is unchanged.
- On Windows, `rwv --help` and the `plugins` array of `rwv doctor --json` name
  a plugin by the verb that runs it: `rwv-lint.exe` is listed as `lint`, not
  `lint.exe`. A `rwv-*` file is a plugin when its extension is in `PATHEXT`, and
  two such files for one verb in one directory are reported as duplicates, the
  one dispatch runs winning in `PATHEXT` order. Unix listing is unchanged.

### Documentation

- The branch-model explanation pages, `branches` and `pyramid-of-stability`,
  are withdrawn from the book until the branch model lands. Pages that linked to
  them point at `lock-as-derived` and `workweave-lifecycle`.
- The reference pages (`cli.md`, `refusals.md`, `doctor-findings.md`, the
  glossary, formats, roles and the plugin protocol), the explanation pages and
  the README describe this release's binary, including every refusal and
  finding above.
- `rwv explain state-claim-held` says to delete the claim file the refusal
  names; `rwv doctor` does not repair a stale claim.
- The integration pages follow one template and describe the shipped behavior.
- The tutorial, the how-to recipes and `adjacent-tools.md` run as written.
- The Concepts pages are grouped into Layout & files, Workweaves & branches, and
  Lock & sync. `sync-semantics` keeps the operator concepts; sync's per-phase
  contract moved to the maintainer documentation.
- `rwv fetch --help` no longer says `--json` without `-j` emits an envelope:
  without `-j` the job count is min(nproc, 8). `rwv lock --help` names
  `rwv materialize`, and `rwv setup claude --help` names every hook it
  registers.

## 0.23.0

### Refusals carry stable names

When `rwv` declines to act on purpose, it now prints a stable kebab-case token
for the *condition* and ends the message with `rwv explain <token>`. The token
names the condition rather than the message, which may be reworded, or the site,
which may move — so what you looked up once stays lookupable.

- `rwv explain <token>` serves that token's entry. The entry is sliced out of the
  published page rather than kept as a second copy, so the terminal and the site
  cannot drift into two spellings.
- `docs/reference/refusals.md` is new and carries one entry per refusal-only
  token, 78 of them. A condition `rwv doctor` also reports keeps its single entry
  on `docs/reference/doctor-findings.md`: one condition has one name and one
  entry, whichever surface you met it on.
- `rwv explain` also serves the VCS wire kinds and the sync failure kinds
  `ff-impossible` and `rebase-failed`. `rwv sync --json` published those and
  nothing explained them.
- The suggestion hint for an unrecognized name now spans tokens as well as verbs.

### Breaking: three tokens leave the `--json` VCS wire surface

`branch-already-exists`, `worktree-exists` and `uncommitted-changes` are gone
from `VcsErrorOutput`. A consumer branching on `cause.kind` can no longer receive
them — it never could. Each was published, schema-conformant and
conformance-tested, and no production path constructed any of them.

The conditions themselves are still reported, and always were, under other
names. A `worktree add` onto a taken path and a git call that fails on a dirty
tree come back as `command-failed` carrying git's own stderr, and
`dirty-checkout` names the dirty-tree condition on the refusal register.

### Fixed

- `rwv activate` no longer dies with a `rwv doctor --fix` remedy when an
  `[integrations.<name>]` block does not parse. It refuses the install hooks up
  front and tells you to edit `rwv.toml`. The old advice pointed at a
  regeneration that has to read the block it had just failed to read.
- Malformed integration settings are their own condition, `malformed-settings`,
  on every verb that meets them. They used to surface as `integration-failed` —
  the runner's one catch-all kind, naming neither the field nor a remedy — and
  `rwv activate` was the last verb still routing them there. `--fix` no longer
  offers a repair for them, because the repair is an edit to `rwv.toml`.
- `rwv add <path> --new --role <role>` records the role you asked for. It parsed
  `--role` and wrote `owned` regardless.
- Errors from `rwv sync`, `rwv sync-to` and the workweave phase transitions reach
  you whole. Ten printing sites rendered only an error's top sentence and dropped
  the context beneath it — including git's own account of why it refused. They
  print the full chain now.
- `rwv sync --json` carries a typed cause on the `ff-impossible` arm. The arm had
  the `VcsError` in hand and discarded it, so a consumer following the documented
  advice to branch on `cause.kind` instead of parsing the message got nothing to
  branch on.
- `untracked-collision` is reported only for untracked collisions. A fast-forward
  refused because a *tracked* file was modified was reported under that name,
  carrying a remedy — move the file — that does not apply to it. The obstructing
  set is now computed instead of parsed back out of git's refusal text, which
  also covers hosts that disable `advice.commitBeforeMerge` (GitHub's macOS
  runner image among them); there the parse recovered nothing and a collision
  arrived as `command-failed` with no path and no `--continue` hint.
- `rwv doctor` sees members outside the built-in registry segments. `rwv add`
  mints the first path segment from the source URL — `local` for `file://`, the
  URL's own host for anything else — while the disk scan walked three hardcoded
  directories. A member outside those three was invisible to every scan keyed on
  that walk: its manifest entry reported as `dangling-reference` advising
  `rwv fetch`, which cannot clear it, and its lock was never compared against its
  HEAD. The walk set is derived from what the manifests name.
- `unreadable-owned-state` advises a repair that works. In a project with no
  cargo workspace, `rwv materialize` exited 0 and left the record byte-identical;
  it rebuilds the ledger there now. Separately, the finding walks every project
  while the repair reaches only the presented one, so the advice names the
  activation route when the affected project is not the active one.
- A marker carrying `primary:` with no usable `project:` no longer reports as
  auto-fixable and then errors under `--fix`. It reports unreadable, with a
  detail that says why.
- `Error: Error:` is gone. Four `rwv add` / `rwv remove` messages spelled their
  own decoration in front of the one the reporter adds, and `rwv fetch`'s
  occupied-project refusal reached stderr twice.
- `rwv explain <unknown>` no longer answers with a suggestion that replaces the
  whole input. The threshold was a flat edit distance of 2, which puts the
  two-character token `io` within reach of any name four characters or shorter —
  and since a suggestion is checked before the external-command fallback, an
  operator running a real plugin verb was told about `io` instead of being
  pointed at their own tool.
- An undeclared-link finding spells its target the way `rwv` spells it, so the
  path in the message can be pasted back into the manifest the name came from.
  On Windows the two halves of that sentence disagreed.
- The refusal over a persisted `strategy="merge"` op-state names its exit —
  `rwv abort`, then re-invoke. That path existed only in a source comment.

### Documentation

- `docs/reference/refusals.md`: new, one entry per refusal token.
- `docs/reference/doctor-findings.md`: one servable entry per integration kind.
- `--remove-undeclared-links` is documented in the surfacing how-to. The flag
  already shipped in 0.22.0; only its documentation is new.
- Registry documentation corrected on four points: `RepoUrl` has no `File`
  variant; registries are fixed at build time rather than user-configurable;
  `--new` takes a canonical path and derives the URL from it, not the reverse;
  and `rwv.toml` is TOML, not YAML.
- Anchors under `docs/` are checked, and the three that did not resolve are
  repaired.

### Internal

- Blocking CI runs `cargo test --no-fail-fast`, so a red leg reports every
  failure instead of a lower bound on them.
- The internals-on-operator-surfaces gate covers every page `docs/SUMMARY.md`
  lists, not only the two generated directories.
- Test and census work across the refusal register, doctor findings, the skip
  audit and the lock-freshness fixtures. No operator-visible effect.
