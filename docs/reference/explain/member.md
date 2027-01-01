# rwv member

## Purpose

Change which repos the active project's `rwv.toml` lists, or how it lists
one: `member add` clones a repo and registers it, `member remove` takes it out,
`member set-role` changes its `role`, `member set-recurse-submodules`
changes whether new checkouts of it populate its submodules, `member set-branch`
declares the branch it follows, `member split-branch` gives it a branch of its
own for commits only this configuration holds, `member set-url` changes its url, `member place`
re-keys it to the path its url places it at and moves its clone, and `member pin` pins it at a
commit you choose.

Each but `member pin` is an **authoring verb**: it mutates the manifest and
regenerates integration-managed content (Cargo workspace, npm workspace, etc.)
so the resulting files can be committed alongside the `rwv.toml` change.
`member add` commits its own change with the member's first pin.

## Invocation

```
rwv member add <url> [--role <role>] [--no-recurse-submodules] [--project <name>] [--no-materialize]
rwv member add <path> --adopt [--role <role>] [--no-recurse-submodules] [--project <name>] [--no-materialize]
rwv member add <creation-address> --new [--param <name>=<value>]... [--params-json <json>] [--role <role>] [--no-recurse-submodules] [--project <name>] [--no-materialize]
rwv member remove <path> [--delete] [--project <name>] [--no-materialize]
rwv member set-role <repo> <role> [--project <name>] [--no-materialize]
rwv member set-recurse-submodules <repo> <true|false> [--project <name>]
rwv member pin <repo> <rev> [--commit] [--project <name>]
rwv member set-branch <repo> <branch> [--new] [--at <rev>] [--url <url>] [--project <name>] [--no-materialize]
rwv member split-branch <repo>... [--project <name>] [--no-materialize]
rwv member set-url <repo> <url> [--project <name>]
rwv member place <repo> [--project <name>] [--no-materialize]
rwv member move <repo>... --to <project> [--project <name>] [--no-materialize] [--json]
```

Every member verb but `member pin` commits its own change and nothing else:
another uncommitted edit to `rwv.toml` or `rwv.lock` stays uncommitted, and so
does your part of a file `rwv` writes a part of, such as `Cargo.toml`; what you
had marked for commit stays marked, and each such file is named. `member pin`
writes `rwv.lock` and commits its pin only with `--commit`. Every member verb
refuses a
project whose `rwv.lock` is unreadable or written by a newer rwv, with the
remedy in the refusal.

`member set-branch <repo> <branch>` declares the branch the member follows and
pins it at that branch's tip, and has two meanings with two spellings: without
`--new` the branch must exist (else `name` `no-such-branch`, naming `rwv fetch`
and `--new`); with `--new` it must exist nowhere (else `name` `exists`) and is
created at the pin or at `--at`. A `--new` naming the branch the entry already
declares changes nothing in the entry. Without `--new`, `--at <rev>` pins the
member at that commit of the branch instead of its tip, and refuses (`pin` `not
on declared branch`) when the branch does not reach it. For an owned or fork
member of a feature, `--at` refuses (`inapplicable-flag`): its pin stays on the
feature's branch and only its entry changes. A name that reads as a commit id
(`name` `a revision`), as a release tag, as a reserved name (`name`
`reserved`) or as a feature branch (`name` `feature`) refuses. `--url <url>`
sets the member's url as `member set-url` does, in the same commit. Entry
changes are reported as `member-changed` until the push branch carries them.

`member set-url <repo> <url>` changes the member's url in the entry and the
lock, and relinks the branch the member sits on to the remote at the new url.
The relink waits for a fetch when the new remote's copy of the branch is not yet
fetched, and says so, naming `rwv fetch`; it refuses (`push-branch`) when the
branch and the new remote's copy have each moved. With no clone on disk it
says `rwv update` clones it. The entry, the lock and the relink change together
or not at all.
`member set-url projects/<name> <url>` records the remote at the url as the
project repo's url remote, adding the remote when the repo has none for it.
Where the new url names the same place as the clone's remote in another spelling,
such as `https://` for `git@`, the remote keeps its url, and the output has the
line that changes it.

`rwv member move <repo>... --to <project>` moves the entries and their pins
from the project it runs against into another, as one commit in each of the two
project repos, and leaves each clone where it is. Both commits are made or
neither: a commit hook that refuses in either project leaves both as they were,
and where the command is killed the next `rwv` command that writes there ends
it. It refuses a name that is not a member of the source project
(`repo-not-in-manifest`), a member the destination already lists
(`repo-already-in-project`), a `--to` that names the source project, a command
that names no member, and a member whose entry in the source's `rwv.toml` has a
change that is not committed: only what is committed goes over. Any other
uncommitted edit stays where it is.

`rwv member move --json` prints one envelope once the move is done: the
project the members left, the one they are in now, and the members moved.
What the move's steps print goes to stderr.

Member move schema: https://raw.githubusercontent.com/cwalv/repoweave/v0.28.4/docs/reference/schemas/member-move.json (`rwv explain member --schema` prints it in full)
`member place <repo>` moves the clone to the path the entry's url places it at
and re-keys the entry, carrying its pin; where a clone of the entry's remote
already stands there it re-keys alone, and where the key is already the
placement it changes nothing. Either way the clone is left holding a remote at
the entry's url, added beside the old one when it has none, so `member set-url`
then `member place` is a whole rename. It runs in the primary weave and refuses a path
another entry or clone holds, a url that places nowhere, and a clone workweaves
hold worktrees of, or an entry another project lists too (`shared-clone-referenced`:
move it there first or remove it from that project). The clone, the entry and the
pin change together or not at all, and it commits as `member place <repo>`.
`member split-branch <repo>...` keeps commits only the checked-out declared
branch holds off a member branch other live weave branches declare too, such
as `main`, where a commit made while this branch is checked out lands. It acts
on owned and fork members of a declared workspace; `rwv lock` and `rwv status`
print the line that runs it where a member carries such commits. Each
named member is given a branch named after the checked-out branch at its
checkout's commit (a branch of that name the commit already holds, checked out
nowhere, is moved forward to it), switched onto it, declared in its entry and
pinned, and one commit holds that for every member named. The shared branch goes back to the newest commit
something else holds (its upstream as last fetched, the committed pin, or a
live lock's pin), and its old tip stays reachable from the new branch. All of
it happens for every member named, or none of it: a commit hook that says no
leaves every branch and file as it stood.
`rwv push` then publishes the new branch, and `rwv switch` between the
configurations moves the member from one declared branch to the other. Every
named member is judged before anything changes, and an edit of a tracked file
refuses (`edits`), as does a branch of the new name that takes in from one of
another name (`push-branch`). One that cannot be split
refuses (`branch-not-splittable`): it carries no commits only this branch
holds on a shared branch, or splitting it would mean guessing, because those
commits do not all sit after what something else holds, a branch of the new
name holds commits the checkout lacks or is checked out elsewhere, the shared
branch is checked out in another workspace, or a remote's copy of the shared
branch already holds commits no lock pins, which moving it back would rewrite. A member with
nothing to split needs nothing: `rwv lock --commit` records its commits where they are.
`rwv member set-branch <m> <branch> --new --at <rev>` gives a member a branch
of its own and leaves the shared one as it is.
`member add` of a registered member refuses a `--role` or
`--no-recurse-submodules` that disagrees with the entry, naming the setter.

Every form but `member pin`, `member set-url` and `member set-recurse-submodules`,
which run no install hook, takes `--no-materialize`, and every form takes
`--project <name>` to operate on that project rather than the
active one (this does not change `.rwv-active`); `--no-materialize` skips
the integration install hooks (`npm install`, `uv sync`, `cargo fetch`, …) of
the regeneration it runs at primary; `rwv materialize` runs them later. Inside
a workweave the hooks are skipped either way.

Run `rwv member --help` for the full clap surface.

## `rwv member add`

### Purpose

Clone a repo and register it in the active project's `rwv.toml`, then
re-run integration activation so ecosystem files (Cargo workspace, npm
workspace, etc.) are updated to include the new member.

#### The commit and the first pin

`add` then commits the entry, the regenerated integration files and
`rwv.lock` in one commit, and records the member's **first pin** in the lock:
the commit it cloned. With `--adopt` the pin is the clone's HEAD where HEAD
sits on the declared branch or that branch's upstream reaches it. A clone
holding commits only it has, and a repo `--new` created with no commits, are
added without a pin and reported as `pin` `none`, with the verbs that give one
(`rwv member pin <repo> <rev> --commit`, `rwv update --remote --repo <repo>
--commit`). Re-running `add` over an entry written by hand gives the member
the pin it lacks, in a commit that carries the entry. The add refuses before
it changes anything when the project directory is not a repository.
Uncommitted changes to other tracked files of the project repo stay out of
every member verb's commit and as they are, named in one line.

#### Clone placement

Clones always land at the **canonical path** under the primary weave root,
regardless of whether `rwv member add` is invoked from inside a workweave. This
reflects the shared-clone topology: member repos are global infrastructure,
with a linked checkout (for git, `git worktree`) providing per-workweave isolation. (See
`rwv explain workweave` for the workweave topology model.)

If a clone already exists on disk at the canonical path and one of its remotes
names the same repository, `add` skips the network clone and registers it. A
clone of anything else refuses (`foreign-clone-at-placement`), naming `rwv
member add --adopt <path>` to register it under its own remote. A directory (empty or
not) or file at the placement that is not a clone refuses
(`non-clone-at-placement`); so does one at the workweave's own placement when
`add` or `add --adopt` runs from a workweave.

#### Submodules

`add` gives the canonical clone the member's submodules from upstream, nested
ones included, as `rwv clone` and `rwv update` do (see `rwv explain update`), so
a checkout created later, which never reaches the network, can check them out
from it. A
submodule that cannot be fetched is a warning, not a failure. On re-running
`add` for a member the manifest already names, its `recurse-submodules = false` is
honored; `--adopt` and `--new` fetch nothing, and so does a new member added with
`--no-recurse-submodules`.

#### Workweave-aware worktree materialization

When `rwv member add` is invoked from inside a workweave, it also creates a
linked checkout (for git, `git worktree`) for the new repo inside the workweave directory. An
owned or fork member is on the feature that the workweave is on, as `rwv workweave create`
has it: the minted `{project}--{workweave}`, or the branch that `--branch` or
`--new-branch` named. Any other member, and any member of a workweave on a declared
branch or on none, is on no branch, at its pin. If the canonical clone has no commits yet (from `--new`), the worktree
creation is skipped; after the first commit, run `rwv member pin <repo> HEAD`
then `rwv doctor --fix` here to materialize it.

#### Adopting an existing clone (`--adopt`)

With `--adopt`, the argument is the path of a clone already under the primary
weave root; a relative path resolves against the directory rwv runs in (or the
`-C`/`-w` directory). The member path recorded is the clone's position under
the weave root containing it. From a workweave, a path inside the workweave
names the member at that position, and the clone registered is the primary's
clone there. `add` reads the URL from the clone's only remote (a clone with
several refuses, `no-remote-url`) and registers it without a network clone. A path that holds no clone refuses
(`no-clone-to-adopt`); a path under no weave root refuses
(`adopt-path-outside-weave`); a workweave path holding a clone that is not a
worktree of the primary's refuses (`foreign-clone-in-workweave`).

#### Spelling the argument

The argument's meaning comes from how it is spelled. A URL — `https://`,
`git@`, or `file://` for a local remote — or registry shorthand such as
`github/owner/repo` is cloned from. An existing clone is registered only under `--adopt`.
Anything else reads as a path, which could mean either, so `add` refuses
(`unresolvable-repo-source`) and names both spellings: `rwv member add
file://<absolute path>` to clone from a local remote, and `rwv member add --adopt
<path>` to register the clone at that path.

#### Creation (`--new`)

`--new` is expected to be rare. The common path is to create the repo with
the registry's own tools (a forge's web UI, `gh`/`glab`, or `mkdir` + `git
init` for a local one) and then run a plain `rwv member add <url>`, which already
works for anything `placement` covers. A repo just created on a forge has no
branch yet, so that add refuses (`no-remote-default-branch`) until a commit is
published there and recorded as the remote's default branch; the refusal prints
the commands. `--new` is a secondary convenience for when that isn't done yet.

With `--new`, the positional argument is a **creation address**, not a URL or
a path — a bare registry name (`local`), or a three-segment shorthand
(`github/acme/fresh`) that fills the `owner` and `repo` parameters for
whichever registry the first segment names. Any parameter the registry still
needs — every parameter, for a bare registry name — is supplied with
`--param <name>=<value>` (repeatable) or as one JSON object via
`--params-json '{"name": "value"}'`. A parameter named in more than one of
these three places refuses rather than picking a winner.

Creation is registry-dispatched: each registry declares its own parameters
and plans what gets created from them.

| Registry | Parameter | Required | Help |
|---|---|---|---|
| `github` | `owner` | yes | the account or organization that owns the repo |
| `github` | `repo` | yes | the repo's name |
| `gitlab` | `owner` | yes | the account or organization that owns the repo |
| `gitlab` | `repo` | yes | the repo's name |
| `bitbucket` | `owner` | yes | the account or organization that owns the repo |
| `bitbucket` | `repo` | yes | the repo's name |
| `local` | `root` | yes | the directory the repository is created under, absolute or relative to where rwv runs |
| `local` | `owner` | yes | the owner segment of the placement path |
| `local` | `repo` | yes | the repo segment of the placement path |

- **A domain registry** (`github`, `gitlab`, `bitbucket`) needs `owner` and
  `repo`. Nothing is created remotely — rwv has no HTTP client — so the
  member is initialized locally (for git, `git init`) and its remote is set to the minted URL as
  an intent. `rwv member add github/acme/fresh --new` and `rwv member add github --new
  --param owner=acme --param repo=fresh` are equivalent.
- **`local`** needs `root`, `owner`, and `repo`. Creation is two-sided: rwv
  creates a **bare** repository at `<root>/<owner>/<repo>` and clones the
  member from it, so the member's remote is real from birth and publishing
  it works immediately (for git, `git push -u`). `root` must already exist (rwv creates
  `<root>/<owner>/<repo>`, not `<root>` itself) and must be outside the
  weave. A relative `root` resolves against the directory rwv runs in — the
  `-C` or `-w` directory when one is given — and the manifest records the
  absolute path it names. `rwv member add local/acme/fresh --new` fills `owner` and `repo` from the
  shorthand and still needs `--param root=<dir>`.

The placement path is always derived from the minted URL, the same way a
plain `rwv member add <url>` derives it — the creation address only selects a
registry and supplies parameters, never a layout.

### Arguments

- `<url>` — repository URL or shorthand. Parsed through the registry
  topology to derive the canonical local path. Accepts `https://`, `git@`,
  `file://`, or registry shorthand such as `github/owner/repo`.
- `--adopt` — the argument is the path of an existing clone under the primary
  weave root, registered without cloning (see "Adopting an existing clone").
- `--role <role>` — role for the repo in the manifest (`owned`, `fork`,
  `dependency`, `reference`). Defaults to `owned`.
- `--no-recurse-submodules` — record `recurse-submodules = false` for the new
  member, so new checkouts of it leave its submodules uninitialized. A member
  the manifest already lists keeps its entry as it is; `rwv member
  set-recurse-submodules` changes it.
- `--new` — create a new repo instead of cloning. The positional argument
  becomes a creation address (see "Creation" above) rather than a URL or path.
- `--param <name>=<value>` — a creation parameter (repeatable). Requires
  `--new`. See the table above for what each registry declares.
- `--params-json <json>` — the same parameters as one JSON object of string
  values. Requires `--new`.

### Output

Progress messages to stderr:

- `Added '<repo-path>' to manifest` — repo was registered.
- `Pinned '<repo-path>' at <commit>` — the commit that went into the lock as
  its first pin; without one, the `pin` `none` report in its place.
- `Committed rwv.toml, rwv.lock` — the commit that records both, printed
  last, after the two lines above.
- `Repository already exists in manifest at '<repo-path>'` — the entry is left
  as it is, and what is missing beside it comes: the clone, from the URL the
  manifest records, the workweave's checkout, the first pin, a surfaced link,
  the commit. So an entry written into `rwv.toml` by hand is finished by the
  same command, and so is a run that was killed while a tool ran. The URL given
  must name the same repo as the manifest's entry, or the add refuses
  (`occupied-placement`).
- `Created the checkout at <path> (<how its files came>)` — in a workweave.
- `Directory already exists at '<path>', skipping clone` — clone present,
  not re-cloned.

Integration activation output (symlinks created/removed) goes to stderr.

A side effect the verb skipped is said on stderr in one line naming the
command that performs it; nothing is said when it skipped none:

- with `--no-materialize`: `[skipped] core: the install hooks did not run
  (--no-materialize); `rwv materialize` runs them`;
- inside a workweave, where an authoring verb runs no hooks: `[skipped] core:
  the install hooks did not run (an authoring verb runs none inside a
  workweave); `rwv materialize` runs them`;
- for a project the weave root does not present (`--project`), whose files it
  regenerates and stops there: `[skipped] core: the weave-root links were not
  refreshed (`<project>` is not the project this weave root presents); `rwv
  activate <project>` refreshes them`, and the same line for the install hooks,
  ending `runs them`;
- for a hook whose tool is not on `PATH`: its `tool-missing` warning.

### Exit codes

- `0` — repo added (or already present), manifest updated, activation
  succeeded.
- `3` — the same, but something stays as it was, and the output names it: in a
  workweave the member's checkout, where a link, a full clone or a checkout of
  another clone stands in its place, or the clone's record of a deleted one in
  its place is locked, holds a stopped operation or does not read; a file you
  edited in a clone that is taken with `--role reference`, which stays writable,
  and all of its files while an operation such as a rebase is stopped there; a
  lock file that a tool left at the weave root in the place of a link, which
  `rwv materialize` takes in. Also where a `post-checkout` hook of the clone or the
  checkout failed, with the line that runs it again.
- non-zero — URL could not be resolved, clone failed, or something refuses the
  change.

The clone, the workweave's checkout, the entry, the pin and the files the
integrations write from it come together or not at all, and are committed in
one commit. A clone is fetched beside its place first, and moves there with the
rest, so one that is cut short leaves nothing in the place and the same command
starts over; what it had brought by then `rwv doctor` names (`interrupted-clone`). A
`post-checkout` hook of yours runs once it stands there, before any
tool. If `rwv` is killed later, the next `rwv` command that writes there
finishes the change and says so; if it is killed while an integration's tool
runs, the next command names the line that makes the commit, the same one again.
A tool that fails is reported as a skipped effect, naming `rwv materialize` to
retry it and `rwv integration set <name> install false` to stop it, and the
member is added without what it makes.

An add that is refused once its clone is there puts the clone in its place all
the same: the error names it and says that once the cause is fixed, re-running
the same add reuses it, or `rwv member remove <path> --delete` in the primary
weave removes it. Fix the cause first either way: the remove regenerates the
project's files too, so it refuses for the same reason while the cause stands.
What `--new` created, the bare upstream under `--param root` and any directory
made to hold it, a refused add removes, and says so.

A user name or password in the URL is written into `rwv.toml` as you typed it,
and `rwv` prints `***` in its place.

### Examples

Add an owned repo (clone + register):

```
rwv member add https://github.com/myorg/myrepo
```

Add a dependency (read-only; won't be pushed or edited):

```
rwv member add https://github.com/third-party/lib --role dependency
```

Register a repo that's already cloned:

```
rwv member add --adopt github/myorg/existing-repo
```

Clone from a local bare repository:

```
rwv member add file:///srv/repos/myorg/lib.git
```

Create a repo at a registry that hosts it (member initialized locally (for git, `git init`),
remote set to the minted URL as an intent):

```
rwv member add github/myorg/new-project --new
```

Create a repo with no registry backing it, from scratch — rwv creates a bare
upstream under `--param root` and clones the member from it:

```
rwv member add local --new --param root=/srv/repos --param owner=myorg --param repo=new-project
```

The same creation, scripted:

```
rwv member add local --new --params-json '{"root": "/srv/repos", "owner": "myorg", "repo": "new-project"}'
```

### Common errors

- *unrecognized URL* — the URL does not parse through any built-in registry
  and has no derivable local path. Check the URL format.
- *not a URL and no registry reads it as shorthand*
  (`unresolvable-repo-source`) — the argument reads as a path. Spell a local remote as `file://<absolute path>`, or pass
  `--adopt` to register the clone at that path.
- *no clone to adopt* (`no-clone-to-adopt`) — `--adopt` names a path with no
  clone.
- *adopt path outside weave* (`adopt-path-outside-weave`) — `--adopt` names a
  location under neither the primary weave root nor the current workweave.
  A relative path resolves against the directory rwv runs in, and a symlink in
  it is followed.
- *foreign clone in workweave* (`foreign-clone-in-workweave`) — `--adopt`
  names a clone inside the workweave that is not a worktree of the primary's
  clone at the same path.
- *non-clone at placement* (`non-clone-at-placement`) — the placement, or
  from a workweave the workweave's own placement, holds a directory or file
  that is not a clone. Move it aside and re-run.
- *foreign clone at placement* (`foreign-clone-at-placement`) — the URL's
  placement already holds a clone of a different repository; register it with
  `--adopt`, or move it aside.
- *no remote default branch* (`no-remote-default-branch`) — the remote has no
  branch, or no default branch is recorded for it. Commit and publish a branch
  there, then record it as the remote's default branch, as the refusal prints.
- *clone failed* — network error or authentication problem; inspect git output.
- *project cannot be loaded* (`unparseable-project`) — `rwv.toml` holds a key
  this rwv does not take, a typo or a newer rwv's key, or `rwv.lock` is
  unreadable or written by a newer rwv. `rwv doctor --fix --drop-unknown-keys`
  removes the unknown keys; `rwv explain unparseable-project/unknown key`
  serves the page.
- *missing creation parameter* — `--new` and a required parameter (see the
  table above) was not supplied by the address, `--param`, or `--params-json`.
- *duplicate creation parameter* — the same parameter name arrived through
  more than one of the address shorthand, `--param`, and `--params-json`.
- *occupied placement* — the URL's or creation address's placement already
  maps to a different URL in the manifest.

## `rwv member remove`

### Purpose

Remove a repo from the active project's `rwv.toml` and re-run integration
activation so ecosystem files (Cargo workspace, npm workspace, etc.) are
updated to no longer include the removed member.

Removing from the manifest does **not** delete the checkout from disk by
default. Use `--delete` to also remove it.

The entry in `rwv.toml`, the pin in `rwv.lock` and the integrations' files go in one
commit, which leaves your other uncommitted edits of these files where they are. The
files are written together or not at all. Where an install hook runs, the commit comes
after it; a run cut short before that is named by the next `rwv` command, with the same
line to run again.

#### Finishing a hand edit

An entry already removed from `rwv.toml` by hand is finished by the same
command. When the path is no longer in the manifest but this workspace still
holds a checkout there that is this project's — this project's `rwv.lock`
still names it, or no other project lists it — `remove` regenerates the
integration files without it and says it was already out of the manifest.
`--delete` then deletes that checkout exactly as it would have deleted a
listed one. A path with no such checkout refuses (`repo-not-in-manifest`).

#### What `--delete` deletes

`--delete` removes the checkout in the workspace the command runs in:

- **In the primary weave**, the canonical clone at its path under the weave
  root.
- **In a workweave**, that workweave's worktree of the repo, and the branch
  the workweave was given in the canonical clone, so nothing of the
  workweave's still claims that clone. A branch holding commits that neither
  the workweave's parent nor the primary weave holds stays, and a warning
  names it. The canonical clone in the primary is never touched from a
  workweave, nor when the change lands: only `rwv member remove <path>
  --delete` in the primary weave deletes it.

The member goes off the list first, and that is committed. The checkout goes only
where nothing is only in it and nothing needs it; there is no flag that lets it go
otherwise. Else it stays as it is, the output names its place and each thing that
holds it, and the exit status is `3`. What holds it:

- **in the primary**, for the clone: an edit or an untracked file, one hidden from the
  VCS too (git: skip-worktree, assume-unchanged); an ignored file, but for what an
  enabled integration declares as its tool's output (`target`, `node_modules`,
  `.venv`); an operation stopped in it; a commit no remote has, whatever names it (a
  branch, a tag, a restore point, edits set aside, a ref of a tool's); a hook, a config value or
  an exclude line that neither the VCS nor rwv wrote; a checkout that stands on it, in
  a workweave or made by hand, one whose folder is missing too; and another project
  that lists it, or whose `rwv.toml` does not read;
- **in a workweave**, for the checkout: an edit, an untracked or an ignored file and a
  stopped operation, as above; a commit on no branch that nothing else has; and a lock
  (git: `git worktree lock`), with the line that unlocks it. Commits on a branch, hooks,
  config and edits set aside are in the clone and stay there;
- **in both**, a repository inside it that is no submodule. A submodule is judged by
  what is in it, as the clone is, and an untouched one goes.

Once nothing holds it, the same line deletes it, although the member is off the list.
Deleting the folder by hand breaks the checkouts that stand on a clone.

Remotes are asked what they have now; one that does not answer counts as having
nothing, and is named. No remote-tracking branch is moved or pruned by it. A remote
that is a directory of this machine counts only while a repository stands there.

A full clone, or a checkout of another clone, that stands in the place of a workweave's
checkout stays, named. Of a link there only the link goes, and what it leads to stays.
Where the checkout's folder is missing, the output says what the clone's record of it
holds, and the record stays. A clone reached through a link further up goes only where
no other weave or workweave has it as its own.

What the remotes are asked about is commits. The files Git LFS keeps beside them
(`.git/lfs`) go with the clone and are not looked at: where a push went past
LFS's own hook, publish them first (git: `git lfs push --all <remote>` in the clone).

(See `rwv explain workweave` for the workweave topology model.)

### Arguments

- `<path>` — manifest-relative path of the repo to remove (as listed in
  `rwv.toml`, e.g. `github/myorg/myrepo`).
- `--delete` — also remove this workspace's checkout from disk (see "What
  `--delete` deletes" above).

### Output

Progress messages to stderr:

- `Removed '<path>' from manifest`, or `'<path>' was already out of the
  manifest; regenerated without it` for an entry removed by hand.
- Integration activation output (symlinks created/removed).
- `Deleted '<checkout>'` when `--delete` removed one, or `It stays at <checkout>:` and
  a line for each thing that holds it.
- Without `--delete`, a line saying the clone stays on disk, where `rwv doctor
  --all` reports it as `orphaned-clone`, and naming `rwv member remove <path>
  --delete`, which removes it.

A side effect the verb skipped is said on stderr in one line naming the
command that performs it; nothing is said when it skipped none:

- with `--no-materialize`: `[skipped] core: the install hooks did not run
  (--no-materialize); `rwv materialize` runs them`;
- inside a workweave, where an authoring verb runs no hooks: `[skipped] core:
  the install hooks did not run (an authoring verb runs none inside a
  workweave); `rwv materialize` runs them`;
- for a project the weave root does not present (`--project`), whose files it
  regenerates and stops there: `[skipped] core: the weave-root links were not
  refreshed (`<project>` is not the project this weave root presents); `rwv
  activate <project>` refreshes them`, and the same line for the install hooks,
  ending `runs them`;
- for a hook whose tool is not on `PATH`: its `tool-missing` warning.

### Exit codes

- `0` — repo removed from manifest (or already out of it), activation
  succeeded, and with `--delete` the checkout is gone.
- `3` — the same, and with `--delete` the checkout stays: something holds it.
- other non-zero — no entry and no leftover checkout at the path, directory
  removal failed, or activation returned an error.

The manifest edit and the regeneration it drives land together or not at all.
When activation refuses before the install hooks run, `rwv.toml` and every
regenerated file are put back as they were, the error says so, and `--delete`
deletes nothing. The install hooks run after that point and have no undo, so
one that fails is reported as a skipped effect and the removal stands.

### Examples

Remove from manifest (keep clone on disk):

```
rwv member remove github/myorg/old-repo
```

Remove from manifest and delete this workspace's checkout:

```
rwv member remove github/myorg/old-repo --delete
```

### Common errors

- *path not in manifest* — the given path does not appear in `rwv.toml` and no
  leftover checkout of this project's is there. Check the exact manifest path
  with `rwv status`.
- *It stays at …* — the member is off the list, and its checkout holds what the lines
  below name. Publish, move out or drop that, then run the same line again.
- *project cannot be loaded* (`unparseable-project`) — as for `member add`:
  `rwv doctor --fix --drop-unknown-keys` removes keys `rwv.toml` does not take.

## `rwv member set-role`

### Purpose

Change a repo's `role` in this workspace's `rwv.toml`, regenerate the
integration-managed files from the edited manifest, and settle the repo's
files for its new role.

The regeneration matters because a
`reference` repo is excluded from every ecosystem's build graph, so making a
repo a reference removes it from a generated Cargo workspace, npm workspace
or `go.work`, and giving it back another role puts it back.

Settling is what makes the role true on disk:

- **To `reference`:** every tracked regular file of the repo loses its write
  bits. Directories keep theirs, so untracked files can still be created and
  the VCS can still replace files on an update. Tracked symlinks are never
  chmod'ed.
- **From `reference`:** the owner's write bit comes back. A file that shares
  its storage with another workspace's copy is first replaced by a private
  copy, because write bits belong to the file rather than to the name.

The change is local to this workspace until it lands. `rwv land` carries
it to the target, which settles the repo on landing, and every other
workspace settles it on its next `rwv sync`. A hand edit of `role` in
`rwv.toml` converges the same way, and `rwv doctor --fix` settles it in
place (`rwv explain member-permissions`).

### Arguments

- `<repo>` — the repo's manifest-relative path, as `rwv.toml` lists it (e.g.
  `github/myorg/myrepo`).
- `<role>` — `owned`, `fork`, `dependency` or `reference`. Any other value is
  rejected before anything is read.

### Output

Progress messages go to stderr: the integration activation output, then the
change made. When the repo already has the role, `role` leaves `rwv.toml`
alone, makes the generated files anew and settles the member's files for that
role, so it finishes a hand edit of the role. A role you typed into `rwv.toml`
and did not commit gives way to the one you name, and the output says so.

A side effect the verb skipped is said on stderr in one line naming the
command that performs it; nothing is said when it skipped none:

- with `--no-materialize`: `[skipped] core: the install hooks did not run
  (--no-materialize); `rwv materialize` runs them`;
- inside a workweave, where an authoring verb runs no hooks: `[skipped] core:
  the install hooks did not run (an authoring verb runs none inside a
  workweave); `rwv materialize` runs them`;
- for a project the weave root does not present (`--project`), whose files it
  regenerates and stops there: `[skipped] core: the weave-root links were not
  refreshed (`<project>` is not the project this weave root presents); `rwv
  activate <project>` refreshes them`, and the same line for the install hooks,
  ending `runs them`;
- for a hook whose tool is not on `PATH`: its `tool-missing` warning.

### Exit codes

- `0` — the role changed (or already was the one asked for).
- `3` — something stays as it is, named with why.
- non-zero — the path is not in the manifest; the change is to `reference`
  while the repo has uncommitted changes to tracked files (commit, set aside or
  discard them first); or the regeneration failed.

The role, the generated files, the write bits of the repo's tracked files and
one commit are written all together or not at all: when activation refuses,
nothing is changed. If the verb is killed in the middle, the next `rwv`
command that writes there finishes it or takes it back, and says which; one
that only reads tells you. The install hooks run after the files are written
and have no undo: one that fails is named, with what the commit has of its
file, and the commit is made all the same. `cargo` is not started where the
change leaves all it reads as it is, such as `owned` to `dependency`; a
`Cargo.lock` that was out of date before then stays so, and `rwv doctor` names
it. A file of the repo that you edit
while a hook runs stays writable and is named. If somebody sets the role to
something else while a hook runs, theirs stays and nothing is committed, exit
3.

### Examples

Keep a repo around as read-only study material:

```
rwv member set-role github/myorg/vendored-lib reference
```

Start working on it again:

```
rwv member set-role github/myorg/vendored-lib owned
```

## `rwv member set-recurse-submodules`

### Purpose

Set a repo's `recurse-submodules` in this workspace's `rwv.toml`, and regenerate
the integration-managed files from the edited manifest. The setting says whether
a new checkout of the member populates the submodules it records, from the
module data the canonical clone already holds and never from the network;
`false` leaves them uninitialized. A checkout that already exists keeps the
submodules it has. The key is written only when it is `false`: `true` is the
default and is not written out.

The change is local to this workspace until it lands, as `member set-role`'s
is. A hand edit of `recurse-submodules` in `rwv.toml` converges the same way,
and one that says another value and is not committed gives way to the value you
name.

The setting, `rwv`'s part of each file it writes a part of, and the end of
tracking for what each weave generates for itself go into one commit. No install
hook runs: `rwv materialize` runs them.

### Arguments

- `<repo>` — the repo's manifest-relative path, as `rwv.toml` lists it (e.g.
  `github/myorg/myrepo`).
- `<true|false>` — the setting to record. Any other value is rejected before
  anything is read.

### Output

Messages go to stderr: what was committed, what stays as it is and why, then the
change made. When the repo already has the setting, the verb leaves `rwv.toml`
alone, regenerates from it, and says nothing changed.

### Exit codes

- `0` — the setting changed (or already was the one asked for).
- `3` — the setting changed, and something stays as it is, named with why: a part
  of `rwv`'s that you changed, a file or link of yours where a link of `rwv`'s
  belongs or in the way there, a link where `rwv` writes a file, a file that each weave generates for
  itself where it is tracked as a link or with settings of yours, an `rwv.toml`
  marked for commit that doesn't parse, or every generated file while a member's
  folder is missing.
- `1` — nothing was written: the path is not in the manifest, a hook of the
  project's refused the commit, or something kept changing meanwhile.

All of it is written or none of it. If it's killed in the middle, the next `rwv`
command that writes there finishes it and says so; one that only reads tells you.

### Examples

Leave a repo's submodules out of new checkouts:

```
rwv member set-recurse-submodules github/myorg/vendored-lib false
```

Populate them again:

```
rwv member set-recurse-submodules github/myorg/vendored-lib true
```

## `rwv member pin`

### Purpose

Pin one member at a commit of your choosing, in either direction, and align
the member to it. It is the verb that gives a member its first pin when
`member add` could not, and the one that moves a pin backward.

### Arguments

- `<repo>` — manifest-relative path of the member (as listed in `rwv.toml`).
- `<rev>` — a commit id, or a name that resolves to one in the member's clone. A branch only the member's remote has, as last fetched, resolves to that remote's tip.
  Where the member follows a declared branch (every member of a declared
  workspace; a `dependency` or `reference` member of a feature), the branch or
  its upstream must reach the commit, or the verb refuses with `pin` `not on
  declared branch`. A name the clone does not resolve refuses with `name`
  `no-such-branch`.
- `--commit` — commit the pin. Every other uncommitted change in the project
  repo, one in `rwv.toml` or another pin in `rwv.lock` included, stays as it is.

### What it does

Every refusal is reported before the lock is written or the member moves. What
follows is then done all together or not at all, the commit included: where a
hook refuses the commit, nothing is changed.

1. A member left detached with commits no branch holds has them kept as a restore
   point.
2. `rwv.lock` takes the pin; the verb says what it replaced, and reports
   `re-pinned` when the new commit does not descend from the old pin.
3. The member is aligned to the pin as `rwv update` aligns it. A `<rev>` behind
   the tip of the branch the member is on leaves the checkout at that tip, and
   the verb reports where it stands against the pin: `pin` `ahead`, or `unpinned`
   when nothing else holds the commits beyond it. Without `--commit` the verb
   prints this command with it, which commits the pin as it stands.
4. With `--commit`, the pin is committed, and nothing else that `rwv.lock` or
   `rwv.toml` holds uncommitted.

A pin at another commit than the one checked out is a decision: `rwv lock` and
`rwv update --remote` leave it where it is, whatever is checked out later, and
name it each time. `rwv member pin <repo> HEAD --commit` pins what is checked
out, and from there the pin goes on with the checkout. The first pin a member
gets is no decision.

A workweave that holds no worktree of the member gets the pin only; `rwv
update` creates the worktree at it. In the primary weave, a missing clone
refuses, naming `rwv update`. A detached workspace refuses.

### Exit codes

- `0` — the pin was written (and committed with `--commit`).
- `3` — the same, and the member stays where it is: the branch it declares takes in
  from one of another name. The output says what ends that.
- other non-zero — nothing is changed: the member is not in the manifest, `<rev>` does not resolve or is
  not on the declared branch, the member cannot move (uncommitted changes, an
  operation in progress), or the commit refused.

### Examples

Give a member the first pin it lacks, at its checkout:

```
rwv member pin github/myorg/lib HEAD --commit
```

Move a pin backward, by name:

```
rwv member pin github/myorg/lib v1.4.0
```

## `rwv member set-branch`

### Arguments

- `<repo>` — manifest-relative path of the member.
- `<branch>` — the branch to declare. It must exist, locally or on a remote as
  last fetched, unless `--new` creates it.
- `--new` — create the branch, which must exist nowhere, at the member's pin or
  at `--at`.
- `--at <rev>` — pin the member at this commit of the branch, or of its
  upstream, instead of its tip; with `--new`, create the branch there.
- `--url <url>` — set the member's url as `member set-url` does, in the same
  commit.

### Exit codes

- `0` — the entry declares the branch and the lock pins the member on it.
- `3` — the same, and something stays as it is, named with why: the member, where the
  branch takes in from one of another name, or what `rwv member set-role` lists.
- other non-zero — a refusal, or a hook of the project's refused the commit, with
  nothing changed. Where an install hook had run by then, the change stands in the
  files, and the output has the line that commits it.

The branch, the member's checkout, `rwv.toml`, `rwv.lock`, the generated files and
the commit come all together or not at all. If the verb is killed in the middle,
the next `rwv` command that writes there finishes it or takes it back, and says
which.

### Common errors

- *`name` `no-such-branch`* — the branch exists nowhere; `rwv fetch` brings a
  remote's copy, and `--new` creates it.
- *`name` `exists`* — with `--new`, the branch exists somewhere.
- *`name` `a revision`*, *`reserved`*, *`feature`* — the name reads as a commit
  id, a release tag, a reserved name or a feature branch.
- *`pin` `not on declared branch`* — `--at` names a commit the branch does not
  reach.
- *`inapplicable-flag`* — `--at` on an owned or fork member of a feature.

## `rwv member split-branch`

### Arguments

- `<repo>...` — the members to split, each a manifest-relative path.

### Exit codes

- `0` — each named member was split.
- `1` — a refusal, with nothing changed; a member with nothing to split is one.
  Where an install hook ran and the commit after it failed, the branches and
  the files stand, and the output names the line that commits them.
- `3` — each was split, and something stays for you to settle, which the output
  names.

### Common errors

- *`branch-not-splittable`* — the member carries no commits only this branch
  holds on a shared branch, or splitting it would mean guessing; a branch of
  the new name holds commits the checkout lacks or is checked out elsewhere;
  the shared branch is checked out in another workspace; a remote's copy of
  the shared branch holds commits no lock pins; or the member has no checkout
  in this workspace.

## `rwv member set-url`

### Arguments

- `<repo>` — the member's path, or `projects/<name>` for the project repo.
- `<url>` — the new url.

### Exit codes

- `0` — the entry and the lock hold the new url, and the branch is relinked, or
  waits for a fetch, said so.
- non-zero — a refusal, with nothing changed.

### Common errors

- *`push-branch`* — the branch and the new remote's copy of it have each moved.
- *waiting for a fetch* — not a refusal: the new remote's copy of the branch is
  not yet fetched; `rwv fetch` brings it.

A user name or password in the URL is written into `rwv.toml` and `rwv.lock` as
you typed it, and so it is in the commit and in what you push. `rwv` prints `***`
in its place, in the commit's message too.

## `rwv member place`

### Arguments

- `<repo>` — the member's path as the entry keys it now.

### Exit codes

- `0` — the clone and the entry stand at the path the url places them at, or
  already did.
- `3` — they do, and something stays as it is, named: a checkout linked to
  the clone whose folder isn't there, or a file you changed.
- non-zero — a refusal, with nothing changed.

### Common errors

- *`shared-clone-referenced`* — a clone workweaves hold worktrees of, or an
  entry another project lists too: move it there first or remove it from that
  project.
- a path another entry or clone holds, or a url that places nowhere, refuses.
- a clone that is a link, that borrows objects by a relative path, that the VCS is
  at work in, or that has a linked checkout with a submodule, refuses: move it to
  its place yourself, and the same line then changes the entry alone. A repository of
  yours inside the clone goes along; one that is a link, borrows by a relative path or
  has a linked checkout refuses too.
- it runs in the primary weave only.

## `rwv member move`

### Arguments

- `<repo>...` — the members to move, from the project the verb runs against.
- `--to <project>` — the destination project.
- `--json` — one envelope once the move is done.

### Exit codes

- `0` — the move is done.
- `3` — the move is done, and something stays as it is that you changed, named;
  or somebody set one of the two `rwv.toml` back while an install hook ran, and
  nothing is committed.
- other non-zero — a refusal, and nothing is written; or a commit failed after an
  install hook had run, and the files stay changed, with the line that commits
  them.

### Common errors

- *`repo-not-in-manifest`* — a name that is not a member of the source project.
- *`repo-already-in-project`* — a member the destination already lists.
- *`member-entry-uncommitted`* — an entry whose change in `rwv.toml` is not
  committed: commit it or undo it.
- a `--to` that names the source project, or a command that names no member,
  refuses.
