# rwv fetch

## Purpose

Bring every remote's branches and tags into each repo's object store, drop the
remote-tracking branches a remote no longer has, and report what moved. `fetch`
is git's `fetch` for the whole project: it moves no local branch, no checkout
and no lock, so it is safe to run at any time, and what it brought is what
`rwv update` and `rwv pull` act on.

It covers the project repo and every member present on disk. A member that is
not on disk is reported as skipped; `rwv update` clones it. A `--role` or
`--repo` selector narrows the fetch to the members it names and leaves the
project repo out. Run in a workweave, `fetch` fetches the canonical clones the
workweave's worktrees share.

### A member's url remote

A member's clone needs a remote that has the member's `url`. When it has none,
`fetch` adds one before fetching, named by the url's owner segment. When that
name is already a remote with another url, `fetch` refuses before it adds or
fetches anything: `name` `taken`, naming the remote and both urls. The choice
printed beneath it configures where the repo pushes and pulls; `rwv explain
name` has the page.

### One fetch at a time per object store

An rwv that fetches into an object store holds that store's fetch claim, and
another rwv fetching into the same store waits for it. Parallel seats that fetch
at once therefore queue instead of failing on a ref lock. A claim held past the
wait budget refuses (`state-claim-held`) naming the file to delete if no rwv is
running.

### A branch the remote rewrote

When a fetch moves a remote-tracking branch to a tip that does not descend from
the old one, `fetch` reports the branch as `rewritten` and keeps the old tip
as a restore point marked `superseded`, named `<remote>/<branch>/superseded-<id>`.
Nothing deletes the commits a rewrite dropped from the remote, so work built on
them stays reachable; `rwv restore-point list` shows the restore point and `rwv restore-point drop`
drops it. A branch the remote deleted is `pruned`, and a prune supersedes
nothing.

### A tag the remote moved

When a remote has moved a tag to another commit than the repo holds it at,
`fetch` still fetches the repo's branches and its other tags, and every other
repo is unaffected: a moved tag is a report, not a failure. The tag is taken,
so it reads what the remote has, unless some project's live lock pins the
commit the repo holds it at, and the report says `tag <name> moved upstream,
taken <old>..<new>`. A commit that only the tag held is kept first, as a restore
point the report names. A tag a live lock pins stays where it is: the report
names the tag, both commits and the locks that pin the old one, and `rwv
member pin` moves the pin. Nothing but the tag changes either way, and the
exit status stays 0. `--json` carries each as an entry of `moved_tags` on the
repo's record, `taken` or `held`.

### A tag the remote lacks

`fetch` leaves a tag only this repo has where it is, unless the repo is configured
to prune tags (git: `fetch.pruneTags` or `remote.<name>.pruneTags` set to true).
Then it deletes every local tag the remote lacks and names each: `tag <name> pruned
(was <id>)`. A tag that was the last hold on a commit is kept first, as a restore
point named `tags/<name>/<id>`, and the line names it. A tag on something other than
a commit stays, for no restore point can hold what it names. `fetch` always prunes,
so the setting takes effect here where the VCS's plain fetch would delete no tag.
`--json` carries each as an entry of `moved_tags`, `pruned`, with `restore_point`
where one was made.

### Which verb brings tags

`fetch` is the only verb that takes a repo's tags from its remote, moves one or
deletes one. The others that fetch (`rwv pull`, `rwv push`, `rwv update --remote`,
`rwv sync`, `rwv land` and `rwv restore-point prune`) leave a repo's tags as they
are, whatever the repo is configured to do.

In a submodule any of these verbs, `fetch` among them, may bring a tag the submodule
lacks, since a submodule is moved only off a commit that has a name there, and a
release can have no other than its tag. None moves or deletes a tag there.

### A fetch line that writes every ref

In a repo whose fetch line writes every ref (git: `+refs/*:refs/*`), the VCS deletes
each local branch the remote lacks and moves each one the remote has. Each branch
that went or that left its commits behind is named with the commit it was at.
Restore points and rwv's other refs stay. While a checkout of the repo is on a branch
the remote has, the VCS refuses that fetch, and the repo is `unconfirmed`.

### A pin no remote-tracking branch reaches

After the fetch, a member that has a remote reports each commit that some
project's live lock pins that no remote-tracking branch of the member reaches:
`pin` `off remote`, listing the locks that hold it. A lock is live when it is
at the tip of a local or remote-tracking branch of any project's repo. Choices
print only in a workspace whose checked-out branch's lock holds the pin:
publishing it, for a feature's; pinning another commit, for a declared
branch's. Elsewhere the report offers waiting and nothing else. It is a report
only: it changes no branch and does not change the exit status. `--json`
carries it as `pins_off_remote` on the member's record.

## Invocation

```
rwv fetch [--role <role>...] [--repo <selector>...]
          [-j <N>] [--json] [--project <name>]
```

- `--role <role>` / `--repo <selector>` — fetch only the members they name.
  Repeat for union. Bare strings match exactly; `re:<pat>` is regex;
  `glob:<pat>` is glob.
- `-j <N>` — run up to `N` repos in parallel. Default: `min(nproc, 8)`.
- `--json` — emit machine-readable output (see Output below).
- `--project <name>` — operate on this project instead of the active project.
  Does not change `.rwv-active`.

Run `rwv fetch --help` for the full clap surface.

## Output

Default text output is one line per branch that moved, or `nothing moved` for a
repo whose remote-tracking branches all stayed, then a summary line:

```
rwv fetch: github/acme/server: origin/main 1a2b3c4d5e6f..9f8e7d6c5b4a
rwv fetch: github/acme/server: origin/feat rewritten 7a7a7a7a7a7a..8b8b8b8b8b8b (the previous tip is kept as superseded)
rwv fetch: github/acme/server: origin/old pruned (was 3c3c3c3c3c3c)
rwv fetch: github/acme/web: nothing moved
rwv fetch: done (2 repo(s) fetched)
```

A repo whose remote could not be completed is `unconfirmed`, the cause named on
stderr; later verbs read its remote-tracking branches as last fetched, and the
run exits `1` after trying every repo.

Under `--json`, `fetch` emits a single envelope after all repos finish, whatever
`-j` is:

```
{
  "$schema": "<url>",
  "repos": [ { "path": "...", "status": "fetched", "moved": [ ... ] }, ... ]
}
```

`repos` lists the project repo first, then the members, sorted by path. Each
record carries `path` (`projects/<name>` for the project repo), `absolute_path`,
`status` (`fetched`, `unconfirmed` or `skipped`), `moved`, and, for
`unconfirmed` or `skipped`, `message`, with `refusal` when the cause is a
refusal token `rwv explain <token>` resolves. Each entry of `moved` carries
`branch` (`origin/main`), `move` (`created`, `advanced`, `rewritten` or
`pruned`) and the tips `from` and `to` that apply.

Schema:

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.4/docs/reference/schemas/fetch.json (`rwv explain fetch --schema` prints it in full)

## Exit codes

- `0` — every repo was fetched or skipped.
- `1` — at least one repo was left `unconfirmed`. Under `--json` the envelope is
  emitted before exit even on failure.

## Examples

Fetch the whole project:

```
rwv fetch
```

Fetch one member and emit the JSON envelope:

```
rwv fetch --repo github/acme/server --json
```

List the branches the remotes rewrote:

```
rwv fetch --json | jq -r '.repos[].moved[] | select(.move == "rewritten") | .branch'
```

## Common errors

- *state-claim-held* — another rwv holds the fetch claim on the object store
  past the wait budget; if no rwv is running, delete the file the message
  names.
- *unconfirmed* — the remote was unreachable, refused, or a ref could not be
  updated; the message carries git's cause. Rerun once the remote answers.
