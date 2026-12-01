# Upgrade to a new rwv on an existing weave

Before replacing the binaries, finish or abort every in-flight operation using the **old** binary. After upgrading, migrate the primary weave root, end any operation an earlier release left stopped, record the primary's branch, then migrate each workweave from inside it. The block is the order the commands run in; `<primary>` is the primary weave root and `<workweave>` a workweave's directory:

```bash
# 1. Before upgrading (with the old rwv binary): in every workspace that
#    holds an operation, finish it or abort it; only then repair until a
#    weave-wide doctor run is clean
rwv status
rwv abort                           # in each workspace whose operation is in progress
rwv doctor --fix --all
rwv doctor --all                    # finish every checkout it reports `set back` (see below) before upgrading

# 2. After installing the new binaries, in the primary:
rwv -C <primary> doctor --fix       # migrate every .rwv-workweave marker, the workweave index and its basedir, reference worktrees, and this checkout's rwv.toml member keys and lock merge driver (Steps 1, 3, 8 and 9)
rwv -C <primary> lock               # only if rwv.lock is in an old format: it is written afresh, pinning nothing (Step 4)

# 3. Only if an operation an earlier release left is still recorded: the
#    lines its refusal prints, in the workspace that holds it, then any
#    naming line step 2 printed (Step 1, and "Ending an operation an earlier release left")
rwv -C <workweave> doctor --fix
rwv -C <workweave> abort --discard-unreadable-record
rwv -C <primary> workweave create <name> --project <project> --dir <workweave>

# 4. The primary's records:
rwv -C <primary> branch set-mode main declared   # record the trunk (Step 6)
rwv -C <primary> branch set-history linear       # say how the trunk accepts landings: linear, merge or ff-only (Step 10)
rwv -C <primary> update                          # record what this workspace aligns its members for (Step 7)
rwv -C <primary> materialize                     # rebuild the record of the generated files rwv accepted (Step 11)
rwv -C <primary> doctor --all                    # names each workweave still to migrate, with its line
rwv -C <primary> materialize --remove-undeclared-links   # optional: unlink retired go.sum root symlink (Step 5)

# 5. Each workweave:
rwv -C <workweave> doctor --fix                  # its own rwv.toml member keys and lock merge driver line (Steps 3 and 9)
rwv -C <workweave> branch set-mode feature --target main   # record its branch (Step 6)
rwv -C <workweave> branch set-history linear     # only a workweave that other workweaves land into: the trunk's value (Step 10)
rwv -C <workweave> update                        # (Step 7)
rwv -C <workweave> materialize                   # (Step 11)

# 6. The primary again:
rwv -C <primary> doctor --fix       # drops the starting states an ended operation left, keeping as a restore point each tip no branch reaches
rwv -C <primary> doctor --all
```

A checkout an earlier release left `set back` (its edits merged or set aside onto a branch's moved tip, the run stopped before it finished) is read by this release as a checkout on no branch, with its edits as plain edits: nothing says which branch it left or that the merge is unfinished. Before installing, finish each checkout the old binary's `rwv doctor --all` reports `set back`, with the line its finding prints, until `rwv doctor --all` reports none.

An in-flight `.rwv-op` or `.rwv-op-lease` file from an older release has no cross-version migration path — resolve it with `--continue` or `rwv abort` on the old binary before upgrading. One left in progress is refused as `unreadable-op-record`, and the refusal prints the lines that end it, in the order they run (see [Ending an operation an earlier release left](#ending-an-operation-an-earlier-release-left)).

For resting state on disk, installing a newer `rwv` does not touch existing files until a command reads them. Each file is migrated according to who owns it:

| File | Where it comes from | Remedy |
|---|---|---|
| `.rwv-op` / `.rwv-op-lease` | In-flight sync state | Finish or run `rwv abort` on the **old** binary before upgrading; left in progress, the lines the refusal prints end it |
| `.rwv-workweave` & member slots | Written by `rwv` itself | `rwv doctor --fix` from the primary weave migrates them |
| `projects/<project>/.rwv-workweave-index` | Written by `rwv` itself | `rwv doctor --fix` rebuilds the index in the project clone from the workweave markers, records the container it named as the basedir, and removes the old file (Step 8) |
| `rwv.yaml` → `rwv.toml` | Hand-authored by you | Rewrite as `rwv.toml` and delete `rwv.yaml` (no `--fix` arm) |
| `version` and `submodules` keys in `rwv.toml` | Hand-authored by you | `rwv doctor --fix` renames them to `branch` and `recurse-submodules` and commits only that rename |
| `rwv.lock` | Generated output | `rwv lock` writes a file that does not parse afresh, pinning nothing; `rwv member pin` gives each member its pin again |
| What a workspace last aligned its members for | Written by `rwv` itself | `rwv update`, once in the weave root and once in each workweave |
| `projects/<project>/.rwv-owned-digests` | Written by `rwv` itself | Every verb that decides from it refuses until `rwv materialize`, once in the weave root and once in each workweave, rebuilds it (Step 11) |
| A weave branch with no record | Written by `rwv` itself | `rwv branch set-mode main declared` records the trunk; `rwv branch set-mode <project>--<name> feature --target main` records a workweave's branch |

## Names a machine consumer reads

A script that branches on `--json` output or on `rwv explain` tokens reads these under their new names:

| Earlier name, as it was spelled | Name now |
|---|---|
| stale-worktree-registration (a `rwv doctor` finding) | `stale-checkout-registration` |
| stale-op-state (a `rwv doctor` finding) | [`op-stopped`](../reference/doctor-findings.md#op-stopped) |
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

## Install the new binaries

Upgrade through the channel the `rwv` you run came from. Two channels installed side by side leave two `rwv` binaries on `PATH`, and the one earlier on `PATH` is the one that runs, whichever you just upgraded.

| Channel | Upgrade with | The `rwv` it left |
|---|---|---|
| Install script | `curl -fsSL https://cwalv.github.io/repoweave/install.sh \| sh`, with `VERSION=<x.y.z>` before `sh` for another release | A file in `~/.local/bin`, or in `INSTALL_DIR` |
| Homebrew | `brew update && brew upgrade cwalv/tap/repoweave` | Under the Homebrew prefix, in a `Cellar` directory |
| pip | `pip install --upgrade repoweave` | A file in the `bin` of the environment pip ran in |
| pipx | `pipx upgrade repoweave` | A link in `~/.local/bin` into the `pipx` environment |
| uv tool | `uv tool upgrade repoweave` | A link in `~/.local/bin` into the `uv` tool environment |
| `cargo install --git` | `cargo install --git https://github.com/cwalv/repoweave --tag v<x.y.z>` | A file in `~/.cargo/bin` |
| Release archive | Download the new archive and copy `rwv` and `rwv-each` over the old ones | Wherever you copied it |

To tell which channel installed the `rwv` that runs, list every copy on `PATH` in the order they are found and follow the first:

```bash
type -a rwv
readlink -f "$(command -v rwv)"
```

A path under `Cellar` is Homebrew's, `~/.cargo/bin` is Cargo's, and a link into a `pipx` or `uv` environment is that tool's. A file in `~/.local/bin` or a `bin` directory of an environment is the install script's, a release archive's or pip's; `pip show repoweave` answers for pip. Each tool also lists what it installed: `brew list --versions repoweave`, `pipx list`, `uv tool list`, `cargo install --list`.

The install script replaces only a file that is a repoweave binary, and refuses a link, such as the one `pipx` or `uv tool` left, naming it. It installs into `~/.local/bin` (or `INSTALL_DIR`) and never into another tool's directory, so running it over a Homebrew install writes a second `rwv` into `~/.local/bin`; where that directory comes first on `PATH`, the Homebrew copy is shadowed, and `brew upgrade` then appears to do nothing. Two copies show up in `type -a rwv`. Remove the one you did not mean through its own channel (`brew uninstall repoweave`, `pip uninstall repoweave`, `pipx uninstall repoweave`, `uv tool uninstall repoweave`, `cargo uninstall repoweave`, or `rm` for the script's and an archive's), then upgrade through the one you keep. `rwv-each` is installed beside `rwv` by every channel and shadows the same way.

Homebrew 6.0 and later load a formula from a tap other than its own only once you trust it, and refuse with an untrusted-tap message until you do. If `brew upgrade cwalv/tap/repoweave` refuses that way, trust the formula, or the whole tap, and run it again:

```bash
brew trust --formula cwalv/tap/repoweave
brew upgrade cwalv/tap/repoweave
```

`brew trust cwalv/tap` trusts every formula in the tap instead; Homebrew's own advice is to trust the specific formula you need. Homebrew's [tap trust page](https://docs.brew.sh/Tap-Trust) holds the rules.

Every release channel installs two executables side by side: `rwv`, and `rwv-each`, the bundled [`rwv each`](../reference/rwv-each.md) plugin. An upgrade by hand from a release archive copies both into the same directory; copying `rwv` alone leaves `rwv each` an [unknown verb](../reference/refusals.md#unknown-verb). Releases before 0.25.0 also installed an executable named generate-explain beside `rwv`, which only maintains this project's own documentation; `rm` it.

If you wrote your own `rwv-each`, as earlier versions of [run a command across repos](./run-a-command-across-repos.md) showed at `~/.local/bin/rwv-each`, rename it to another verb before upgrading:

```bash
mv ~/.local/bin/rwv-each ~/.local/bin/rwv-myeach    # now run as: rwv myeach
```

What each channel does with a file you wrote at the path it installs `rwv-each` to:

| Channel | Your file |
|---|---|
| Install script | Refuses before installing anything, and names the file |
| `pip install`, `pip install --user` | **Replaced without a word** |
| Release archive, copied by hand | **Replaced**, as any copy over an existing file is |
| `uv tool install` | Refuses (`Executable already exists`) and links neither executable |
| `cargo install --git` | Refuses (`binary already exists in destination`) and installs neither executable |
| Homebrew | Installs into its own prefix, never `~/.local/bin`; `brew link` refuses a file already at its own target |

A script you keep in a directory earlier on `PATH` than the new install shadows the bundled plugin, so `rwv each` keeps running yours. `rwv doctor --json` lists every `rwv-each` it finds in its `plugins` array and marks each copy that loses `shadowed: true`.

## Migrate files from an older release

From inside a workweave, the marker is checked first, then the manifest, then the lock. Each step below quotes the refusal you will see and the command that clears it.

## Step 1 — a legacy workweave marker

A `.rwv-workweave` written by an older `rwv` lacks the workweave's `name` (and, older still, `parent`, or is YAML). Every command run from inside that workweave refuses immediately, including `rwv doctor` itself, and names the command that migrates it:

```text
Error: <workweave>/.rwv-workweave is a legacy workweave marker, written by an earlier release (YAML, or missing the required `parent` or `name` field). Run `rwv doctor --fix` from the primary weave, not from inside this workweave: resolving the marker precedes the repair, so a self-invoked `--fix` hits this same refusal and changes nothing:
  rwv -C <primary> doctor --fix
```

Resolving which workspace the command is running in happens before `doctor`'s repair logic runs, so a self-invoked `--fix` inside the workweave cannot rewrite its own marker. Run it from the primary weave:

```bash
rwv -C <primary> doctor --fix
```

One run migrates every marker a checkout of the project clone sits in, wherever its directory is, `--dir` workweaves included, and every marker in a workweave container. Each takes the name the project's workweave index records for its directory, read from the file an earlier release kept at `projects/<project>/.rwv-workweave-index` while it stands; the same run then rebuilds the index (Step 8) and removes that file. A workweave the index does not list takes the name its directory name `<project>--<name>` spells. One whose name nothing records is reported with the command that names it, run in the primary as printed:

```bash
rwv -C <primary> workweave create <name> --project <project> --dir <workweave>
```

It writes the name into the marker and records the workweave, changing nothing else there. While an operation another workspace holds leases the primary, as one an earlier release left stopped does, `workweave create` refuses there, so the finding prints the lines that end that operation first and the naming line last; run them in that order. The same pass replaces any legacy symlinked `reference` member slots with read-only git worktrees and settles file permissions.

## Step 2 — a legacy project manifest

A `rwv.yaml` with no `rwv.toml` beside it is refused at error severity, and there is no `--fix` arm for it: no release converts one. `rwv doctor` reports:

```text
[error: legacy-manifest-format] core: <project>: <dir>/rwv.yaml is a YAML manifest; rwv reads rwv.toml and converts no other format. Make the repository the project with `rwv init <project> --history <linear|merge|ff-only> --adopt-project-repo`, then declare each member <dir>/rwv.yaml lists with `rwv member add --adopt <path> --role <role>`; <dir>/rwv.yaml is then read by nothing.
```

Make the project repository the project, then declare each member the YAML file lists, adopting the clone already at its path:

```bash
rwv init <project> --history <linear|merge|ff-only> --adopt-project-repo
rwv member add --adopt <path> --role <role>   # once per member rwv.yaml lists
```

`rwv.yaml` is then read by nothing; remove it through the VCS when you no longer want it.

## Step 3 — member-entry keys an earlier release wrote

An `rwv.toml` whose member entries name `version` for the tracked branch, or `submodules` for the submodule setting, does not load. Every verb that reads the manifest at the checked-out tip refuses with `unparseable-project`, and `rwv doctor` reports it as [`unparseable-project`](../reference/doctor-findings.md#unparseable-project) / `pre-schema`:

```text
[error: unparseable-project/pre-schema] core: <project>: failed to parse rwv.toml at <dir>/rwv.toml: rwv.toml names member-entry keys an earlier release wrote: `version` is now `branch` in <member>; `rwv doctor --fix` rewrites them and commits only that rewrite: TOML parse error at line 4, column 1
```

A verb that reads the manifest refuses instead, naming the same repair:

```text
rwv lock: projects/<project>: unparseable-project here
    <member>: `version` is now `branch`
choices:
  rewrite the keys an earlier release wrote, committing only that
    rwv doctor --fix

rwv explain unparseable-project
```

Run the repair from the project's checkout: in the primary weave root, then inside each workweave, whose checkout carries its own `rwv.toml`; the primary's `rwv doctor --all` names each workweave still to do as [`unmigrated-workweave`](../reference/doctor-findings.md#unmigrated-workweave), with its line:

```bash
rwv doctor --fix
```

It renames `version` to `branch` and `submodules = "skip"` to `recurse-submodules = false`, and drops `submodules = "local"`, which is what an absent `recurse-submodules` means. Comments and key order stay. It makes one commit holding only that rename, and leaves every other uncommitted edit, to `rwv.toml` and to other files, where it was. It declines, changing nothing, while another file is staged or a rebase, merge or cherry-pick is in progress in the project repo; deal with that, then run it again.

A commit other than the checked-out one that still names the old keys declares nothing to the commands that read it, such as `rwv sync` reading the target's `rwv.toml`. Its `rwv.lock`, whose format did not change, is still read, so its pins still count.

## Step 4 — a stale-format lock

With the manifest loading, a `rwv.lock` left in its pre-JSON shape fails to parse. `rwv doctor` reports:

```text
[error: unparseable-project/malformed] core: <project>: failed to parse rwv.lock at <dir>/rwv.lock: rwv.lock could not be parsed; restore it from version control, or run `rwv lock` to write it afresh — a lock that does not parse pins nothing, so each member then needs its pin back from `rwv member pin` or `rwv update --remote`: expected value at line 1 column 1
```

Write a fresh file, then pin each member at the commit its checkout is at. A lock that does not parse pins nothing, so `rwv lock` alone leaves every member without a pin:

```bash
rwv lock
rwv member pin <repo> HEAD    # once per member; add --commit to the last one
```

`rwv member pin --commit` commits the rewritten `rwv.lock`; without it the file stays uncommitted, which `rwv push` and the next landing refuse. `rwv doctor` (or `rwv status`) then reports the workspace clean.

## Step 5 — a leftover `go.sum` link on a Go weave

Earlier versions declared `go.sum` at the weave root of a Go weave instead of `go.work.sum`. After upgrading, `rwv doctor` reports the old `go.sum` symlink as a weave-root link at a name the project no longer declares. Remove the symlink with:

```bash
rwv materialize --remove-undeclared-links
```

That unlinks only the undeclared symlink without touching any target file.

## Step 6 — a weave branch with no record

Every weave branch has a record that says how it is used, kept on the project repo's records branch. A branch an earlier release made has none, and the verbs that align, lock, land or publish refuse it, naming `rwv fetch` (the record may be published but not yet fetched) and `rwv branch set-mode`:

```text
rwv lock: projects/<project>: target unrecorded (main)
choices:
  look for what may be published but not yet fetched
    rwv fetch
  say how this branch is used: feature work onto `<T>`, or declared
    rwv branch set-mode main feature --target <T>
    rwv branch set-mode main declared
```

Record the trunk, `main` or whatever branch the project repo is on in the primary weave, as `declared`, from the primary:

```bash
rwv branch set-mode main declared
```

Then record each existing workweave's branch, `<project>--<name>`, as a feature onto the branch it was made from, from inside that workweave:

```bash
rwv branch set-mode feature --target main
```

`rwv branch list` shows every weave branch with its record, and `unrecorded` for the ones still to do. `rwv init` and `rwv clone` record the trunk themselves, and `rwv workweave create` records the branch it makes, so a weave made by the new release has nothing to migrate.

## Step 7 — every seat runs `rwv update` once

Each workspace keeps the branch it last aligned its members for, in state of its own beside the project repo's. A workspace an earlier release made has none, so `rwv status` lists the project as `project unaligned` and the members as they stand, and nothing is moved. Run `rwv update` once in the weave root, and once from inside each workweave:

```bash
rwv update
```

It records the state, and puts each member where the checked-out project branch expects it: a `dependency` or `reference` member of a feature whose branch is checked out in another workspace detached at its pin, and any member on a branch other than the expected one back on it, where every commit it holds stays on some other ref. A member that would leave commits behind stays where it is and is reported with them and the commands that keep them. `rwv update` never writes `rwv.lock`. A workweave made by the new release records its state when it is created, so it needs no run.

A member of a workweave that still carries the branch shape an earlier release used, `<project>--<name>/<segment>`, makes `rwv workweave create` and `rwv update` refuse with `pre-flat-branch-shape` and name the bridge version to step through, as the next section describes.

## Step 8 — a workweave index at the old path

An earlier release kept each project's workweave index at `projects/<project>/.rwv-workweave-index`. The index now lives in the project clone, in the directory its worktrees share, so the primary and every workweave reach one copy and a clean of the project's working tree cannot remove it. A file left at the old path is read by nothing as the index: every verb that reads it refuses as `unreadable-workweave-index`, whatever shape the file is in, and names the command that rebuilds it.

```bash
rwv -C <primary> doctor --fix
```

The rebuild runs after the markers are migrated (Step 1), so it lists the workweave each checkout of the project clone sits in, by the name its `.rwv-workweave` marker records, writes the index into the project clone with the container the old file recorded as the basedir, so `rwv workweave create` keeps placing new workweaves where the earlier release did, and removes the old file. Where no file records a container, the fix says where new workweaves will be created and prints, for each other directory the existing workweaves stand in, the line that records it:

```bash
rwv -C <primary> workweave set-default-create-basedir <dir> --project <project>
```

If the old file was committed to the project repo, the removal leaves the deletion for you to commit.

## Step 9 — the lock merge driver an earlier release set up

An earlier release assigned `rwv.lock` the `rwv-ours` merge driver (`rwv.lock merge=rwv-ours`, or `merge=ours`, in `.gitattributes`, with `merge.rwv-ours.driver = true` in the clone's config), which kept one side of every lock merge silently. `rwv.lock` now merges through the lock merge driver: `rwv.lock merge=rwv-lock`, with `merge.rwv-lock.driver` naming `rwv lock --merge-driver %O %A %B`. Every verb that writes the project repo or its lock refuses the old setup, or none, as `missing-lock-merge-driver`, before it writes anything; `rwv explain missing-lock-merge-driver` serves the entry.

Run the repair in each checkout of the project repo whose branch carries the old line:

```bash
rwv doctor --fix
```

It writes the line last in the checked-out commit's `.gitattributes`, where no other line of the file outranks it, committing only that, and in the working file with its other edits in place, and replaces the clone's config. A definition or attribute from outside the project repo's files that still outranks rwv's is named, and the finding stays until you remove it. The same run that rewrites the checkout's `rwv.toml` keys (Step 3) does this too. Every workweave shares its clone's config; another branch carries its own `.gitattributes` and is migrated where it is checked out.

## Step 10 — the trunk's history

An earlier release recorded no top-level `history`. The first `rwv sync` or `rwv land` that does not fast-forward refuses `history unset`, naming `rwv -C <primary> branch set-history <h>`. Set it in the primary once its records are in place, before any workweave lands:

```bash
rwv -C <primary> branch set-history linear
```

A workweave made by the earlier release shares a merge base with the trunk whose `rwv.toml` still names the earlier keys; that base is read as `rwv doctor --fix` rewrites it, so a workweave whose branch never set `history` lands without changing the trunk's.

A workweave that other workweaves land into, such as a long-lived seat that task seats were forked from, records no `history` of its own either. `rwv land` from a seat that lands into it refuses `history unset`, and so does `rwv sync` in a seat under it. Run `rwv branch set-history <h>` in each such workweave, with the same value as the trunk, before anything lands into it:

```bash
rwv -C <workweave> branch set-history linear
```

A project created from now on records its `history` when it is made: `rwv init <name> --history <h>` and `rwv clone <source> --init-manifest --history <h>` both require it, so only projects made by an earlier release need this step.

## Step 11 — the record of the generated files rwv accepted

Each project directory holds `.rwv-owned-digests`, rwv's record of the generated files it last accepted there, such as the weave `Cargo.lock` of a project with `cargo-workspace` on. The file an earlier release wrote is in a format this release does not read. Until it is rebuilt, every verb that decides from it refuses as `unreadable-owned-state`, naming `rwv materialize`, and `rwv doctor` reports the same kind as an error. `rwv update` does not read it, and does not rebuild it. Run `rwv materialize` once in the weave root, and once from inside each workweave:

```bash
rwv materialize
```

It empties the record, re-derives the generated files the project has, and names each one it records afresh as rwv's. A generated file you had edited is recorded with your edit; to drop the edit, remove the file and run `rwv materialize` again.

## Ending an operation an earlier release left

A `.rwv-op` an earlier release wrote carries no record schema, so this release neither resumes nor rolls it back. Every verb that reads it refuses with `unreadable-op-record`, and `rwv status` reports it, in every workspace whose marker this release reads; inside a workweave whose marker is unmigrated, the marker refusal of Step 1 comes first. The record's refusal lists the lines that end the operation, in the order they run:

```text
  rwv -C <primary> doctor --fix
  rwv -C <workspace> doctor --fix
  rwv -C <workspace> abort --discard-unreadable-record
```

The first is printed while the marker of the workspace holding the record is unmigrated, and the second while that workspace's `rwv.toml` names keys an earlier release wrote and its project repo is stopped in no rebase or merge. The last removes the record and releases the lease and claims the operation held; it moves nothing back, since without its record which tips are the operation's own cannot be told, and lists what it leaves: each repo stopped in a rebase or merge, and each starting state. While the record stands, no `rwv doctor --fix` anywhere in the weave drops its starting states. Finish or cancel a stopped rebase with the VCS, as the discard prints (for git, `git -C <checkout> rebase --abort`); the primary's `rwv doctor --fix` then keeps each starting state tip no branch reaches as a restore point and drops the starting states.

## A project a newer rwv wrote

Every table of `rwv.toml` and both levels of `rwv.lock` are strict: an `rwv` that meets a key it does not read refuses to load the project, so a setting a newer release added is never read by an older one as if it were absent. The refusal names the key, its line and the key it is nearest to, and says it is a typo or was written by a newer rwv than the one running, naming that one's version:

```text
rwv.toml takes no `linkk` in `[workweave]` at line 7 (did you mean `link`?): a typo, or written by a newer rwv than this one (0.27.2): upgrade, as "Upgrade to a new rwv on an existing weave" says; …
```

When another machine's newer rwv wrote the project, upgrade this machine's `rwv` (see [Install the new binaries](#install-the-new-binaries)) rather than removing the key: `rwv doctor --fix --drop-unknown-keys` removes every key the running rwv does not read, and the next commit carries the removal to every machine. An unknown field in `rwv.lock` is refused the same way, and the same upgrade answers it; `rwv lock` would write the lock afresh without the field.

A key a newer release adds that is safe to ignore is named in the file's `ignore-if-unknown` list (see [the list](../reference/formats.md#ignore-if-unknown)), and an rwv that reads the list reads such a key as absent, reporting it in `rwv status` and `rwv doctor`, rather than refusing. The list binds only a release that reads it. An earlier one refuses `ignore-if-unknown` itself, and its `rwv doctor --fix` removes the list together with every key it names, committing that: the first time a project's file lists a key, every machine sharing it must already run a release that reads the list. Upgrade them all first; until then no verb writes the list, as no key is listed.

A value this rwv has no spelling for, in a key it does read (a `role`, `type` or `history` a newer release added, in `rwv.toml` or `rwv.lock`, or an integration setting), is refused the same way: the message says the file holds a value this rwv does not know, a typo or written by a newer rwv than the one running, and the same upgrade answers it.

## Branches in the pre-flat shape

A release drops the repair arms for on-disk states older than some version. The one state whose absence of repair is not silent is a workweave's branch name occupied by branches of the shape `<project>--<name>/<segment>`: `rwv workweave create` and `rwv update` refuse with `pre-flat-branch-shape` and name the bridge version, the newest release that still migrates them. Install it, run `rwv doctor --fix --all` until `rwv doctor --all` reports clean, then install the newer rwv again.

## Related

- [File formats reference](../reference/formats.md) — `rwv.toml`, `rwv.lock`, and `.rwv-workweave` schemas
- [Doctor findings reference](../reference/doctor-findings.md) — `legacy-manifest-format`, `legacy-workweave-marker`, `workweave-drift`, and `unparseable-project`
- [Reconcile repos with the lock](./reconcile-repos.md) — verifying lock alignment once formats are migrated
