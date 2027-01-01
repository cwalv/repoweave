# File formats

Reference for the on-disk files repoweave reads and writes.

## `rwv.toml` — project manifest

The source of truth for which repos belong to a project. Committed in the project repo at `projects/<name>/rwv.toml`. Every change to it has a verb (`rwv member …`, `rwv integration …`, `rwv workweave set-link`, `set-copy` and `set-disposable`, `rwv branch set-history`, `rwv lock --commit`), and the file stays plain enough to read and edit: a hand edit is recoverable, and the next verb converges whatever it left. rwv writes the rest.

```toml
history = "linear"

[repositories."github/chatly/server"]
type = "git"
url = "https://github.com/chatly/server.git"
branch = "main"
role = "owned"

[repositories."github/chatly/web"]
type = "git"
url = "https://github.com/chatly/web.git"
branch = "main"
role = "owned"

[repositories."github/chatly/protocol"]
type = "git"
url = "https://github.com/chatly/protocol.git"
branch = "main"
role = "owned"
history = "merge"

[repositories."github/socketio/engine.io"]
type = "git"
url = "https://github.com/chatly/engine.io.git"
branch = "main"
role = "fork"

[integrations.npm-workspaces]
enabled = false

[integrations.pnpm-workspaces]
enabled = true
```

Repo paths contain `/`, so they are quoted table keys. A project with no repos yet is a bare `[repositories]`, as `rwv init` writes it. Every manifest declares `repositories`: a file without it, an emptied or truncated one included, is no manifest, and every verb that reads it refuses rather than read it as a project with no members. Removing the last member leaves the bare `[repositories]` in place, whatever layout the members were written in.

A verb that changes `rwv.toml` (`rwv member add`, `rwv member remove`, the `rwv member set-*` verbs, `rwv branch set-history`) edits only the entries and keys it sets, adds or removes. Table order, comments, blank lines, key order inside the tables it does not touch, and line endings stay as you wrote them (a file whose lines end in both ways is written in the ending most of its lines have). A changed value keeps its trailing comment. Comments at the top of the file stay on top down to the last blank line; a comment with no blank line between it and the first table or key belongs to that table or key, and goes with it if a verb removes it. A new member's table goes at its sorted place when the repository tables already stand in sorted order, and otherwise after the last of them; a new key in an existing table goes at its usual place when that table's keys stand in the usual order (`type`, `url`, `branch`, `role`, `recurse-submodules`, `history`), and otherwise at its end. An entry you wrote as an inline table or with dotted keys keeps that form. Two spellings are normalized wherever they stand, not only in the entry a verb changes: `[repositories ."x"]` headers (a space or quotes around `repositories`) take the spelling of the first such header in the file, and dotted-key lines of different members written interleaved are grouped by member. The result declares what the verb set either way.

`rwv.toml` accepts only the top-level keys `history` and `ignore-if-unknown` and three top-level tables: `repositories`, `integrations`, and `workweave`. Every table is strict at every depth: a key no table takes is refused wherever it stands (see [Unknown keys](#unknown-keys)). Project identity comes from the `projects/<name>/` directory path rather than a `[project]` table, and the legacy `[lock]` table is retired because `rwv.lock` always records 40-character commit SHAs: a file holding one does not load, and `rwv doctor --fix` removes the table, committing only that.

### `repositories` entries

Keyed by canonical local path (`<registry>/<owner>/<repo>`). Each entry:

| Field | Required | Description |
|---|---|---|
| `type` | yes | VCS type. Currently `git`. |
| `url` | yes | Clone source: a URL (`https://…`, `git@…`, `file://` for a local remote) or registry shorthand (`github/owner/repo`), as `rwv member add` was given it. Every clone resolves shorthand through the built-in registries, so `rwv clone` or `rwv update` on another machine clones the same remote. |
| `branch` | yes | The branch the member tracks. |
| `role` | yes | One of `owned`, `fork`, `dependency`, `reference`. |
| `recurse-submodules` | no | `true` (the default, and not written when rwv writes the file) or `false`. See [Submodules](#submodules). |
| `history` | no | `linear`, `merge` or `ff-only`: how this branch accepts landings of this member, overriding the top-level `history`. See [`history`](#history). |

Any other key in an entry is refused as an [unknown key](#unknown-keys) unless [`ignore-if-unknown`](#ignore-if-unknown) lists it. `version` and `submodules`, the retired spellings of `branch` and `recurse-submodules`, are rejected too: a project whose entries name one does not load, and `rwv doctor` reports it as [`unmigrated`](./doctor-findings.md#unmigrated) / `member-keys`. `rwv doctor --migrate` renames the keys in place and commits only that rename; see [Upgrade rwv](../how-to/upgrade-rwv.md).

`branch` is branch-only by design: the manifest declares which branch to *track*, while `rwv.lock` records the exact commit SHA you *are* on. Specifically:

- **`rwv member add <url>`** populates `branch` from the remote's default branch, and `rwv member add --new` from the branch the new repo is on.
- A `branch` that reads as a commit id (seven or more hex digits) or a release tag (`v2.0`, `v0.3.4-rc1`) fails to parse, naming the value and its line, and `rwv member add` refuses with [`name`](./refusals.md#name) `a revision` rather than record such a branch.
- **`rwv update --remote`** reads `branch` to know which remote branch tip to advance each repo to before recording the advanced tips in `rwv.lock`.
- **`rwv clone`** and **`rwv update`** check a new clone out on the local counterpart of the branch `branch` names, and `rwv update` puts a present checkout there too, moving it off another branch only where every commit it holds stays on some other ref.
- **`rwv clone`**, **`rwv update`** and **`rwv sync`** align checkouts to the 40-character commit SHA in `rwv.lock`. A member that `rwv clone` or `rwv update` clones and the lock has no entry for is checked out at the tip of `branch` instead; neither verb records it, and neither does `rwv lock`: `rwv member pin` and `rwv update --remote` give a member its first pin.

The role for your own code is spelled `role = "owned"`; a manifest spelling it any other way fails to parse.

#### Submodules

When rwv creates a checkout of a member — `rwv workweave create`, or a member a workweave lacks created by `rwv update`, `rwv member add`, `rwv sync`, `rwv land` or `rwv doctor --fix` — it checks out each submodule the member records from the copy of that submodule's repository the canonical clone already holds, nested submodules included. It never uses the network for this. The files are cloned or linked from the same submodule in the weave's other checkouts where the filesystem allows, as a member's own files are. A `reference` member's submodule files are read-only like the rest of its files.

The canonical clone gets that copy from the network verbs. When `rwv member add`, `rwv clone` or `rwv update` clones a member or finds it present, it checks out every submodule whose directory in the canonical clone is empty, nested ones included, from its upstream remote, and fetches into a copy it already holds any commit a checkout of the member records that the copy lacks. A copy's own checkout in the canonical clone is not moved by that fetch.

A submodule whose recorded commit the canonical clone does not hold stays empty, and `rwv doctor` reports it as [`uninitialized-submodule`](./doctor-findings.md#uninitialized-submodule) / `unfetched`. `rwv update --repo <path>` run in that workweave fetches it and checks it out.

`recurse-submodules = false` leaves a member's submodules empty in the canonical clone and in every checkout rwv creates, and doctor does not report them. So does git's own `submodule.<name>.update = none`, from `.gitmodules` or the repository's config, for that one submodule.

The repo set is modeled on vcstool's `.repos` format, extended with `role` and optional `integrations` and `workweave` tables.

### `history`

How the branch whose `rwv.toml` this is accepts landings, and how a feature cut from it takes its work in: the top-level `history` for the project branch and every member without its own, a member entry's `history` for that member. `linear` fast-forwards, else rebases onto the receiving branch; `merge` fast-forwards, else makes a merge commit; `ff-only` lands only by fast-forward, the rebase happening when a feature takes the target's work in. Any other value fails to parse, naming it and its line.

There is no default and no role implies one: a project whose `rwv.toml` names none has the setting unset, and no verb writes one implicitly. `rwv branch set-history <h> [--repo <path>]` writes it and `--unset` removes it, committing only that change; `rwv lock --commit` commits a hand edit of it. The setting is content of the branch, so a branch cut from another starts with its setting. Two projects listing one member whose live weave branches record different values for it are reported by `rwv doctor` as [`history-disagreement`](./doctor-findings.md#history-disagreement).

### `integrations` block

Optional. Only overrides need to be listed — integrations not mentioned use their own defaults.

```toml
[integrations.npm-workspaces]
enabled = false

[integrations.pnpm-workspaces]
enabled = true

[integrations.static-files]
enabled = true
files = ["turbo.json", ".eslintrc.json"]
```

Per-integration config keys vary; see [reference/integrations](./integrations/index.md). `rwv integration set-enabled <name> <true|false>` writes `enabled`, and `rwv integration set <name> <key> <value>` any other key, `--unset` removing one.

The block is as strict as the rest of the file. An `[integrations.<name>]` table whose `<name>` is not a built-in integration, a key its integration does not read, and an unknown key in a table nested in its settings (inside `[integrations.cargo-workspace.members."<repo>"]`, or a `{ path = "..." }` entry of `static-files` `files`) are refused as [Unknown keys](#unknown-keys) are:

```
rwv.toml takes no `hide-dotfile` in `[integrations.vscode-workspace]` at line 4 (did you mean `hide-dotfiles`?): a typo, or written by a newer rwv than this one (<version>): upgrade, as "Upgrade to a new rwv on an existing weave" says; `rwv doctor --fix --drop-unknown-keys` removes it, keeping the checkout as a restore point, then `rwv integration set vscode-workspace hide-dotfiles 'false'` writes what was meant
```

So does an `enabled` that is not `true` or `false`, such as `enabled = "false"`, which names the table and the line of the value:

```
`enabled` in `[integrations.cargo-workspace]`: invalid type: string "false", expected `true` or `false`
```

Like any manifest parse error, these stop every verb that loads the manifest: `rwv doctor` reports the project as [`unparseable-project`](./doctor-findings.md#unparseable-project), and `rwv status` and `rwv prime` skip it with a warning. A value of the wrong type for a `cargo-workspace`, `go-work`, `static-files` or `vscode-workspace` key the integration does read is reported by `rwv doctor` as [`malformed-settings`](./doctor-findings.md#malformed-settings) instead; an unknown key in that same table may go unreported until the value is corrected.

### `workweave` block

Optional. Declares gitignored paths (relative to the weave root) that `rwv workweave create` should carry from the source workspace into each new workweave:

```toml
[workweave]
link = [".env.local", "config/dev.key"]
copy = [".cache/build-seed"]
```

| Field | Required | Description |
|---|---|---|
| `link` | no | Gitignored paths to symlink from the source workspace into the new workweave. |
| `copy` | no | Gitignored paths to deep-copy from the source workspace into the new workweave. A copy writes over what the checkout or a hook put at the path, and never through a link: a link at the path or above it stays, the primary's is not copied there, and the create says so and goes on. |
| `disposable` | no | Paths at a workweave's root that deleting it removes without asking, though rwv did not make them. |

`rwv workweave set-link [<path>...]`, `rwv workweave set-copy [<path>...]` and `rwv workweave set-disposable [<path>...]` write each list, naming none to clear it. `discard-unrecognized`, which an earlier release read here, is retired: a file holding it does not load, and `rwv doctor --migrate` removes it, committing only that. Removing what nothing declares disposable is asked for on each run, with `--discard-unrecognized`.

Both lists default to empty and only apply to gitignored artifacts (secrets, local caches, local overrides). Tracked files inside member repositories do not need to be listed here: `rwv workweave create` provisions every member as a git worktree and automatically shares file storage with the source checkout via copy-on-write reflinks (or hardlinks for read-only `reference` files on Linux) when the filesystem supports them.

### Unknown keys

A key no table of `rwv.toml` takes is refused wherever it stands: at the top level, in a member entry, in `[workweave]`, in an `[integrations]` table, or in a table nested in an integration's settings. Where the file would load without such keys, every verb that reads it refuses with [`unparseable-project`](./doctor-findings.md#unparseable-project) `unknown-key`, naming each key with its line and the key it is nearest to:

```
rwv.toml takes no `linkk` in `[workweave]` at line 7 (did you mean `link`?): a typo, or written by a newer rwv than this one (<version>): upgrade, as "Upgrade to a new rwv on an existing weave" says; `rwv doctor --fix --drop-unknown-keys` removes it, keeping the checkout as a restore point, then `rwv workweave set-link .env` writes what was meant
```

Each such key is a typo, or was written by a newer rwv than the one reading the file: a setting a newer release added is refused by an older one, never read as absent, unless the file lists it in `ignore-if-unknown` (below). Where another machine's newer rwv wrote it, the remedy is to upgrade (see [Upgrade rwv](../how-to/upgrade-rwv.md#a-project-a-newer-rwv-wrote)). `rwv doctor --fix --drop-unknown-keys` keeps the checkout as a restore point (`rwv restore-point list`), removes the keys and commits only that removal; it never renames a key, and `rwv doctor --fix` alone leaves them. Where a key is nearest one a verb writes, the refusal names that verb filled with the value written under it (`branh = "dev"` in a member entry names `rwv member set-branch <member> dev`).

### `ignore-if-unknown`

A top-level list of the keys an rwv that does not know them reads as absent rather than refusing:

```toml
ignore-if-unknown = [
    "repositories.*.mirror",
    "workweave.scratch-patterns",
]
```

Each entry is a dotted key path, quoted where a bare key cannot spell a name, with an unquoted `*` standing for any one member, integration, map key or array element. It names one key, and whatever the key holds goes with it. An rwv reading the file:

- reads a key it knows as it always does, listed or not: the list never hides a known key. An entry naming one is reported, by `rwv status` and as the doctor warning [`listed-known-key`](./doctor-findings.md#listed-known-key), since a release that reads the list but not the key would ignore it, and the next write removes the entry;
- refuses a retired key, listed or not, naming `rwv doctor --fix`;
- reads a key it does not know that an entry matches as absent, and reports it: `rwv status` prints one line, and `rwv doctor` a warning, [`ignored-manifest-key`](./doctor-findings.md#ignored-manifest-key), naming the key and the known key it is nearest to;
- refuses a key it does not know that no entry matches, as [Unknown keys](#unknown-keys) says;
- refuses an entry that is not a key path; an entry that matches nothing has no effect.

The list is derived: no verb edits it, and a verb that writes `rwv.toml` leaves it naming exactly the keys present that are safe to ignore. A release lists a key it adds only when ignoring it keeps what the operator meant (a key whose absence loosens what rwv guards is never listed, so an older rwv refuses it), and only for a key added after the first release that reads the list. Each write keeps an entry naming a key present that this rwv does not know, and removes an entry naming nothing present or naming a key this rwv knows and does not list. The list is written one entry per line, sorted, and only while it names something; a merge of `rwv.toml` merges it entry by entry, so two branches that each add one keep both.

The list binds only an rwv that reads it: see [Releases across machines](../explanation/joints/releases-across-machines.md) for what each release promises a project a newer one wrote. No key is listed yet.

## `rwv.lock` — pinned revisions

Written by the verbs [listed below](#the-verbs-that-write-the-lock). Same repository table as `rwv.toml` but JSON, with `type`, `url` and a `version` that holds each repo's commit id — never a tag or branch name, even when a tag points at HEAD. A name can be moved or deleted after the lock is written; a commit id cannot.

```json
{
  "repositories": {
    "github/chatly/server": {
      "type": "git",
      "url": "https://github.com/chatly/server.git",
      "version": "c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d3"
    },
    "github/chatly/web": {
      "type": "git",
      "url": "https://github.com/chatly/web.git",
      "version": "e1f2a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9f0"
    },
    "github/chatly/protocol": {
      "type": "git",
      "url": "https://github.com/chatly/protocol.git",
      "version": "7a3b2c1d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b"
    }
  }
}
```

An entry pinned by a tag or branch name rather than a commit id is state only rwv 0.23.0 and earlier wrote: every verb that writes the lock, `rwv lock` among them, refuses it as `unmigrated` `below-floor`, writing nothing, and `rwv doctor --migrate` lists it. Each names the bridge, rwv 0.27.2's `rwv lock --commit`, which records the commit id each name points at and keeps every pin.

Both levels are strict: a field other than `repositories` at the top, or other than `type`, `url` and `version` in an entry, refuses the lock, naming each field and the version of the rwv reading it, as a lock a newer rwv wrote; so does a value this rwv has no spelling for. Every verb that writes the lock refuses such a lock the same way, writing and committing nothing, since an rwv that does not read a field cannot recompute it. This holds for the lock it reads from the working tree, from HEAD, and from another commit it merges, replays or picks. A lock that does not parse for any other reason is refused too, by every verb that writes one, naming the fix: the pins it held are in version control, and no verb can compute from the checkouts the ones a person set.

### The verbs that write the lock

- `rwv lock`, `rwv lock --commit`, `rwv update --remote` and `rwv member pin`: the pins are recomputed from the checkouts, or set by name.
- `rwv member add`, `remove`, `move`, `set-branch`, `set-url` and `place`, `rwv branch create` and `rwv workweave create`: HEAD's lock is committed with the manifest edit.
- `rwv switch` writes no lock, but aligns the members to the lock of the branch it opens, so it refuses a lock it cannot read the same way.
- `rwv sync`, `rwv land` and `rwv pull`, `--merge-upstream` included, and their `--continue`: the lock is recomputed for the landing, or built from both sides' pins.
- `rwv cherry-pick`: the picked commit's pins are carried onto the branch.
- `rwv init` writes a first lock where the project has none, and read no earlier one.
- `rwv lock --merge-driver` merges the lock in a merge rwv does not make; a side it cannot read leaves the conflict standing.

`rwv push`, `rwv doctor`, `rwv activate`, `rwv update` without `--remote`, and `rwv pull --reset-to-upstream` write none.

`rwv.lock` is derived state. Do not hand-edit; it is recorded by `rwv lock` and the verbs that name a commit, by `rwv sync`, and by `rwv land`. See [lock-as-derived](../explanation/joints/lock-as-derived.md).

`sha256sum rwv.lock` is the project fingerprint — two locks with the same checksum pin the same commit of every repo. They are pins, not a description of the checkouts: a working tree whose HEAD has moved past its lock reads the same checksum, and `rwv status` or `rwv doctor --locked` is what compares the two.

Each workspace (primary weave or workweave) owns its own `rwv.lock`. A `rwv lock` from a workweave updates the workweave's lock, not primary's.

### Re-pins by name in lock commits

A lock commit made by a verb that re-pins members by name ends with one `Rwv-Repin` trailer per member whose pin it moves, forward or backward: the member's path as a JSON string, its old pin (`none` where the lock had none), its new pin, both as full commit ids, and the verb:

```
lock: refresh 1 repo

  - github/chatly/server: 0123abcd4e5f

Rwv-Repin: "github/chatly/server" 7a3b2c1d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b 0123abcd4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b member pin
```

`member pin` is a decision: the pin names another commit than the one checked out, and `rwv lock` and `rwv update --remote` leave it where it is, whatever is checked out later, until `rwv member pin <m> HEAD --commit`. That one is recorded as `member pin HEAD`, and the pin goes on with the checkout. A member's first pin is no decision and records nothing; one that `rwv member pin` moves before any commit has it is, and its old pin is `none`.

`unknown` in the verb's place says that nobody could say who set the pin: the commit took it in while the notes rwv keeps of its own writes didn't read. It is no re-pin by name. `rwv lock` and `rwv update --remote` leave such a pin and say that nobody can say, until `rwv member pin <m> HEAD --commit`.

`rebase` in the verb's place says that the member's branch was rewritten, by a rebase of rwv's or by a reword, an amend or a rebase in git, and the pin went along. `rwv lock` goes on moving such a pin.

The verbs that write it: `rwv member pin --commit`; `rwv member set-branch`, and `--set-branch`, `--set-new-branch` and `--pin` on `rwv branch create` and `rwv workweave create`; `rwv lock --commit` over a pin that `rwv member pin` or a hand edit set and no commit has yet, as `member pin`, and over a member's `branch` changed by hand, as `lock --commit`; `rwv update --remote --reset-to-upstream <repo> --commit`, for the member it names. The old pin is the one the commit's first parent's lock holds, so a merge commit's trailer reads against the branch the merge was made on. Of a pin taken from a checkout that descends from it, `rwv lock`, with or without `--repo`, a relock by `rwv update --remote` or `rwv sync`, rwv's own merges, and `rwv member add` write none.

`rwv push` reads it: a merge in the pushed range that left a member's pins unmerged is waived (`pin` `waived`) only by a commit at or after it, the merge's own included, whose trailer re-pins that member backward to a commit reaching neither pin the merge left. A commit made with git carries no trailer and waives nothing; a trailer whose pins are not the ones the commit's parent and the commit itself hold waives nothing and is listed. `rwv member pin <m> <rev> --commit` is the by-name re-pin `pin` `unmerged` offers.

## Branch records

Lives on the `rwv-records` branch of the project repo: an orphan branch with no working tree and no history in common with any weave branch, so it carries no `rwv.toml` and is no weave branch. `rwv branch set-mode` writes it, and so do `rwv init`, `rwv clone` and `rwv workweave create`; every verb that aligns members, locks, lands or publishes reads it. It holds one file per weave branch, in one flat tree, named for the branch with `%` written `%25` and `/` written `%2F` (`feat/x` is the file `feat%2Fx`), so a branch and a branch below its name (`a` and `a/b`) each keep their own file. A file whose name is not one a branch name encodes to (a directory, a raw `/`, any other `%` sequence) is not read as a record, and rwv never changes or removes it. Each commit on it ends with a trailer naming the release that wrote it:

```
records: set feat-x feature

Rwv-Writer: 0.25.0
```

An entry is a small TOML file. A feature names the branch it lands into, `target`, and that branch's mode when the entry was written, `as`; a declared branch names only its mode:

```toml
mode = "feature"
target = "main"
as = "declared"
```

```toml
mode = "declared"
```

When two writers recorded one branch differently and a merge met both, the entry holds only `conflict`, an array of the two values, until `rwv branch set-mode` writes one:

```toml
conflict = [
  { mode = "declared" },
  { mode = "feature", target = "main", as = "declared" },
]
```

An entry with any other shape (an unknown key, a `feature` without `target`, a file that is not TOML) reads as `target` `unreadable` for that branch alone; the other entries read as usual, and `rwv branch set-mode` rewrites it. The writing release is named by the trailer of the commit that last changed the entry.

The branch is read from the records remotes as well as from this repo: each remote-tracking records branch of the project repo's url remote and of every remote a project branch here publishes to is merged into the local one, entry by entry against their merge base. An entry changed on one side takes that side, one changed alike on both takes that value, and one changed differently is stored as a `conflict`. A remote added only to fetch someone's branches is read as nothing. A verb that only reads (`rwv branch list`, `rwv status`, `rwv log`, `rwv fetch`) does the merge in memory and writes nothing; a verb that writes a record, aligns, locks, lands or publishes commits the merge first. Writers move the local branch with a compare-and-swap, so two verbs writing at once lose neither write.

The branch name `rwv-records` and every name below it (`rwv-records/…`) are reserved: no weave branch takes them (`name` `reserved`). Do not write the branch by hand; the next `rwv branch set-mode` converges whatever a hand edit left.

## `.rwv-active` — active project marker

Lives at the weave root. Single line: the active project name.

```
web-app
```

`.rwv-active` is the **single source of truth** for the active project within a workspace. There is no CWD-based override; `cd projects/<name>/` does not switch projects.

Updated by `rwv activate <project>`, by the `rwv init`, `rwv clone` or `rwv update` that activates a project when none is. A file that is empty or holds anything but a project name selects nothing: a verb that reads it refuses (`unreadable-active-project`) instead of acting as if no project were selected. Action verbs (`rwv lock`, `rwv member add`, `rwv sync`) read it; pass `--project <name>` for a one-shot override without changing the file. A verb that writes into its project, run from inside `projects/<other>/` while the file names a different project, refuses (`cwd-in-inactive-project`) rather than act on the one the file names.

## `.rwv-workweave` — workweave marker

Lives at every workweave directory root, and is a workweave root's *only* identity file — a workweave never carries `.rwv-active` beside it, and `rwv doctor` reports a root holding both. Records the workweave's identity, its name and its parent. The project clone's workweave index keeps the same name and `parent`, with the workweave's path, so a marker that is lost or edited is written again from the index and the workweave's project checkout being a worktree of that clone; a verb that does not destroy the workweave restores it and says so, and `rwv workweave delete` and `rwv land --retire` refuse instead, naming `rwv doctor --fix`.

Written by `rwv workweave create <name>`, which, run inside a workweave, also duplicates that workweave's state; removed with the workweave by `rwv workweave delete <name>` or `rwv land --retire`.

```json
{
  "primary": "/home/user/work",
  "project": "web-app",
  "name": "fix",
  "parent": "/home/user/.workweaves/web-app--feat"
}
```

| Field | Description |
|---|---|
| `primary` | Absolute path to the primary weave |
| `project` | Project name this workweave is forked for |
| `name` | The workweave's name, wherever its directory is; an index lost or unreadable is rebuilt from it |
| `parent` | Absolute path to the workspace the workweave was forked from. `primary` value when forked from primary; the parent-workweave path when forked from inside another workweave |

All four fields are required, and no other is taken: a JSON marker naming a field or a value this rwv does not know was written by a newer rwv. Every verb run inside that workweave refuses it as `unreadable-marker`, naming the field and the upgrade, and neither a verb nor `rwv doctor --fix` writes it again. A marker in YAML format is refused as `unreadable-marker`. A JSON marker with no `name` is state an earlier release wrote: any invocation from inside it refuses, naming `rwv doctor --migrate`, which runs from there and writes the name the project's index records; a marker no index records a name for is reported as `unreadable-marker` with the `rwv workweave create` line that names it. See [Upgrade rwv](../how-to/upgrade-rwv.md#3-migrate-rwv-doctor---migrate).

Consumed by:

- `rwv land` — lands into the target the feature's record names.
- `rwv land --retire` — lands, then deletes the workweave on success.

See [workweave hierarchy](../explanation/joints/workweave-hierarchy.md) for one-hop semantics.

## `rwv-workweave-index` — workweave registry

Lives in the directory the project clone's worktrees share (git: `.git/` of `<primary>/projects/<project>/`), so the primary and every workweave reach the same one, and a clean of the project's working tree cannot remove it. Machine-local JSON state, written and updated by `rwv workweave create`, `delete`, `set-default-create-basedir`, and `rwv doctor --fix`.

It records the project's default workweave basedir once `set-default-create-basedir` has written one (`<parent-of-primary>/.workweaves` until then), and, for every workweave created for the project, its absolute path and the workspace it was forked from. `-w <project>--<name>` and `rwv workweave list` resolve through the paths; the parents are what restore a workweave's marker whole. Its field-level schema is an implementation detail; read it through `rwv workweave list` and `rwv doctor`. One that does not parse refuses every verb that reads it as `unreadable-workweave-index`, and `rwv doctor --fix` rebuilds it from the workweave markers on disk: the basedir, and any workweave whose directory holds no usable marker, are not carried over. A file at `projects/<project>/.rwv-workweave-index` is an earlier release's index: it refuses as `unmigrated`, and `rwv doctor --migrate` writes the index afresh and removes it. One that names a field or a value this rwv does not know was written by a newer rwv: it refuses the same way, naming the upgrade, and `rwv doctor --fix` leaves it as it is.

A file at `<primary>/projects/<project>/.rwv-workweave-index`, where earlier releases kept the index, is not read: every verb that reads the index refuses it as `unmigrated` `index-path`, and `rwv doctor --migrate` writes the index into the clone and removes the file. See [Upgrade rwv](../how-to/upgrade-rwv.md#3-migrate-rwv-doctor---migrate).

## `rwv-workspace-state` — what the workspace last aligned for

Lives in the project repo's private directory for the checkout (`git rev-parse --absolute-git-dir` in `projects/<project>/`), so the weave root and every workweave each keep their own and none is tracked. It holds the branch the workspace last aligned its members for, or that it aligned them detached, and, for each branch it aligned, that branch's mode and the member entries it aligned them by, and the record it last saw each branch hold. `rwv branch create` forgets what it held for the name it creates, so a branch made under a deleted one's name starts with nothing stored.

`rwv update` writes it when it aligned every member of the project and what it holds changed, and writes nothing otherwise; `rwv switch` writes it when it moves the workspace, `rwv branch rename` carries what it holds for the old name to the new one, and `rwv init`, `rwv clone` and `rwv workweave create` record it for the workspace they make. `rwv branch set-mode` and `rwv branch create` store the record they write, and `rwv sync` stores the record it reads where none is stored. `rwv status` reads it to say whether the project repo has moved to another branch since, and whether the checked-out branch's record changed elsewhere (`target` `record changed`). A file that names a field or a value this rwv does not know was written by a newer rwv: every verb that reads it refuses as `newer-workspace-state`, and none writes it. A file that cannot be read or does not parse reads as absent, and `rwv status`, `rwv update` and `rwv switch` say so: a workspace with no state is `project unaligned`, `rwv branch rename` leaves such a file as it is, and the next `rwv update` or `rwv switch` writes it again. Each workspace keeps its own and only a verb acting on that workspace writes it, so it is published whole, with no claim. Its field-level schema is an implementation detail; read it through `rwv status`.

## `.rwv-owned-digests` — attested generated-file and surfaced-link ledger

Lives at `<workspace>/projects/<project>/.rwv-owned-digests` (with a transient `.rwv-owned-digests.lock` sibling while a write is in flight). Machine-local JSON state (excluded via `.git/info/exclude`) that records SHA-256 digests of ecosystem files produced by integration install hooks (such as `Cargo.lock`, `package-lock.json`, `pnpm-lock.yaml`, `uv.lock`) alongside digests of what of `rwv.toml` and `rwv.lock` they were made from.

Used by `rwv doctor` (`derived-state-stale`) to tell whether the inputs of such a file changed since it was made. It also records the weave-root links `rwv` surfaced into the project directory, so a link `rwv` made at a name the project no longer declares can be told from one you made: the next verb that surfaces the project removes the first, and only reports the second. Under `last-wrote` it records what `rwv`, or a tool it ran, last wrote: the digest of each generated file and of `rwv.lock`, of `rwv`'s part of each file you edit too, of each `[workweave]` `copy` entry as it was copied, and the pins `rwv lock` and `rwv update --remote` took from the members, or `rwv member pin` set. What stands there now and is not in it counts as yours. One without `last-wrote` was written by an earlier rwv: every verb that writes in a workspace with such a project refuses it as `unmigrated` [`digests-format`](./migrations.md#digests-format). One that does not parse refuses every verb that decides from it as `unreadable-owned-state`, and `rwv materialize` rebuilds it, noting of each pin in no commit yet that nobody can say who set it; one that names a field or a value this rwv does not know was written by a newer rwv, refuses the same way naming the upgrade, and is not rebuilt.

## `.rwv-op` — owner op record

Written at the **initiating workspace** (the owner) when a `rwv sync`, `rwv land`, `rwv pull`, `rwv update --remote`, `rwv cherry-pick` or `rwv adopt` operation starts, and cleared by the same verb on success or precondition refusal. It is the sole copy of mutable op state: it records the op's parameters and which phase it reached, so a run that stopped mid-way can be finished with the verb's `--continue` or undone with `rwv abort`. Preserved on phase failure for exactly that reason. A record this rwv does not read whole is refused by every verb, `rwv abort` included, as `unreadable-op-record`; `rwv abort --discard-unreadable-record` ends it.

While a verb runs the operation it holds `.rwv-op.running` beside the record, which `rwv abort` and `--continue` read to refuse while that process runs; a verb that was killed holds nothing. The record's presence is what those verbs mean by "an operation is in progress" — `rwv abort` with no `.rwv-op` present reports `no operation in progress`. See [resume or abort a mid-op sync](../how-to/resume-or-abort-mid-op-sync.md) for the operator path.

## `rwv-one-run-takes` — what a branch took in or landed for one run

Lives in the directory the project clone's worktrees share, with a `rwv-one-run-takes.lock` claim beside it. Machine-local state, written by `rwv sync --target <b>` and `rwv land --target <b>`, by the landing of `<b>` that `rwv land` makes, and by `--taken-own` and `--taken-landed`. It records, per repo, the commits a branch shares with another weave branch it named for one run, so that once that branch lands, a plain `rwv sync` carries only the branch's own commits. Its field-level schema is an implementation detail; read it through the `pin` `taken for one run` and `off lineage` refusals.

## `.rwv-op-held` — thin lease pointer

Written at every **other workspace the op mutates** (never at the owner workspace), and cleared when the owning op completes or is aborted. It gives mutex semantics — a second op against the same workspace is refused while the lease is held — and points back at the owner's `.rwv-op` so `--continue` and `rwv abort` can find the full record from either end.

Both files are written and removed only by the verbs above. Nothing else should parse or edit them: to learn whether an operation is in flight, read `rwv status --json` rather than the files. Their field-level schemas are an implementation detail of rwv's resume logic and are documented with the rest of the internals, out of this reference.

## `.rwv-op-lease` — what keeps rwv 0.28.4 and earlier out

Lives at the root of every workspace: the primary's and each workweave's. Releases up to 0.28.4 keep the lease of an operation under this name. They take this file for one that a newer rwv wrote, and refuse there every command that writes as `unreadable-op-lease`, naming the upgrade. `rwv doctor --fix` of such a release runs all the same.

`rwv init`, `rwv clone`, `rwv workweave create` and `rwv doctor --migrate` write it. Where it is missing, the next command that writes in the workspace writes it again and says so, so deleting it is how to go back to such a release: [Releases across machines](../explanation/joints/releases-across-machines.md#machine-local-state) gives the line. A lease that such a release wrote is no such file: it refuses as `unmigrated` [`op-record-schema`](./migrations.md#op-record-schema) until its operation is ended.

## Directory layout

repoweave uses a flat, provenance-based layout for repos: `{registry}/{owner}/{repo}/`. Project directories live under `projects/{name}/`, and `.workweaves/` lives as a sibling of the weave root by default (`<parent-of-primary>/.workweaves/`).

```
~/
├── work/                                     # weave root (primary weave)
│   ├── github/
│   │   ├── chatly/
│   │   │   ├── server/                       # member repo (clone)
│   │   │   ├── web/                          # member repo
│   │   │   └── protocol/                     # member repo
│   │   └── socketio/
│   │       └── engine.io/                    # member repo (fork)
│   │
│   ├── projects/
│   │   ├── web-app/                          # project repo
│   │   │   ├── rwv.toml
│   │   │   ├── rwv.lock
│   │   │   ├── package.json                  # generated workspace file
│   │   │   ├── package-lock.json             # ecosystem lock file
│   │   │   └── docs/
│   │   └── mobile-app/
│   │       ├── rwv.toml
│   │       ├── rwv.lock
│   │       └── docs/
│   │
│   ├── package.json -> projects/web-app/package.json       # symlink to active project
│   ├── package-lock.json -> projects/web-app/package-lock.json
│   ├── go.work -> projects/web-app/go.work
│   ├── go.work.sum -> projects/web-app/go.work.sum
│   ├── node_modules/                         # tool state, in no repo
│   ├── .venv/                                # tool state, in no repo
│   └── .rwv-active                           # "web-app"
│
└── .workweaves/                              # sibling container for workweaves
    └── web-app--payments/                    # one workweave
        ├── github/chatly/server/             # worktree (role: owned)
        ├── github/chatly/web/                # worktree (role: owned)
        ├── github/socketio/engine.io/        # worktree (role: fork)
        ├── github/other/reference-lib/       # worktree, read-only (role: reference)
        ├── projects/web-app/                 # worktree
        └── .rwv-workweave                    # primary: ~/work, parent: ~/work
```

The `.workweaves/` subtree is created and destroyed by `rwv workweave create` and `rwv workweave delete` (or `rwv land --retire`, which lands the work and deletes in one step); `create` run inside a workweave is how an existing workweave is duplicated. The layout is shown so the paths in error messages and `rwv status` output are legible — not as a structure to assemble, relocate, or copy by hand.

The first path segment is a **registry** — a short name for where the repo lives. Built-in registries: `github` → `github.com`, `gitlab` → `gitlab.com`, `bitbucket` → `bitbucket.org`, plus `local`, which names no host at all. The set is not configurable. A URL on any other host still resolves: the segment becomes the URL's own host, or `local` for a `file://` URL — the same segment name the `local` registry uses, though reached by that host-derivation rule rather than by looking the registry up by name.

`local` is reachable only as an `rwv member add --new` creation address (`rwv member add local --new --param root=<dir> --param owner=<owner> --param repo=<repo>`): it never matches an existing URL or shorthand, so it cannot be the registry an ordinary `rwv member add <url>` resolves through. Creating through it is two-sided — rwv creates a bare repository under `<dir>` as well as the member checkout — because there is no forge behind `local` to have created one already. See [reference/cli](./cli.md) for the full `--new` invocation and [roles](./roles.md) for how a created member's role is recorded.

- **Repos are regular clones** at the weave root. `cd github/chatly/server && git status` works; no bare repos. (A workweave's checkouts are git worktrees — see the `.workweaves/` tree above.)
- **Ecosystem files are symlinked** at the weave root to the active project's directory. Real files live in `projects/<name>/`.
- **Ecosystem lock files are committable** alongside `rwv.toml` in the project directory.
- **Project repos** have `rwv.toml` and `rwv.lock`. They don't contain importable code — build tools never look at `projects/`.
- **Tool state directories** (`node_modules/`, `.venv/`, `target/`) are at the weave root, outside every repo, regenerated by the ecosystem install commands.

### Project paths

Project paths default to `projects/{name}/`. If names collide across organizations, a project can live at a scoped path instead: `projects/{owner}/{name}/` or `projects/{registry}/{owner}/{name}/`. `rwv clone` refuses with [`project-dir-occupied`](./refusals.md#project-dir-occupied) when the directory for the name is already taken.

`rwv` commands that take a project path require the path *as created* — if the project lives at `projects/chatly/web-app/`, use `chatly/web-app`, not `web-app`.

### Names, and the characters they exclude

Because workweave directory names, `-w <project>--<name>` addresses, and ephemeral branch names all render a `(project, workweave)` pair as a single flat token (`chatly+web-app--payments`), `rwv` excludes separator characters from its own labels:

| Entity | Excluded characters / patterns | Why & doctor finding |
|---|---|---|
| **Project name** (`projects/<name>/`) | `--`, leading/trailing `-`, `+` | `--` joins `<project>` and `<workweave>`; `/` in a scoped project path (`chatly/web-app`) is encoded as `+`. Reported by `rwv doctor` as [`unnameable-project`](doctor-findings.md#unnameable-project). |
| **Workweave name** | `--`, leading/trailing `-`, `/` (`+` is allowed) | Kept single-segment so `<project>--<workweave>` is unambiguous on sight and valid as a flat git branch name. Reported under [`workweave-tree-integrity`](doctor-findings.md#workweave-tree-integrity). |
| **Member repo name** (`<registry>/<owner>/<repo>`) | *None beyond standard path rules* | Member repos containing `--` or `+` work unchanged; the exclusions apply only to project and workweave labels. |

## Related

- [reference/cli](./cli.md) — verbs that read/write these files
- [reference/roles](./roles.md) — role definitions for `rwv.toml`
- [reference/glossary](./glossary.md) — terminology
- [lock-as-derived](../explanation/joints/lock-as-derived.md) — why `rwv.lock` is output-only
- [workweave hierarchy](../explanation/joints/workweave-hierarchy.md) — `.rwv-workweave` shape
