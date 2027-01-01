# Upgrade to a new rwv on an existing weave

A weave an older release made is upgraded in five steps, in this order, whichever release it was made by. What one release changes, and the steps that take a weave from a given release to it, are in that release's `### Upgrade:` section of the [CHANGELOG](https://github.com/cwalv/repoweave/blob/main/CHANGELOG.md). [Migrations](../reference/migrations.md) lists every migration `rwv doctor --migrate` runs, the releases that wrote the state each one reads, and the oldest release it reads.

## 1. Finish or abort every operation on the old binary

An operation records its state in a form only the release that wrote it reads. Before replacing the binaries, in every workspace that holds an operation, finish it or end it with the **old** binary:

```bash
rwv doctor      # in the primary, lists the stopped operation of every workweave
rwv status      # names the operation a workspace holds
rwv abort       # in each workspace whose operation is in progress, or finish it with the verb's --continue
```

An operation an old binary left stopped is not lost to the new one: `rwv doctor --migrate` prints the line that discards its record, and step 3 runs it.

## 2. Install both binaries

Upgrade every `rwv` that reaches the weave before step 3: another terminal's, an agent's, a container's. An older one left behind writes nothing there afterwards.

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

`VERSION=` takes any release from 0.25.0 on; for an earlier one the script installs nothing and prints the line that runs that release's own installer. Installing an older release after a newer one has run in a weave is unsupported: the older `rwv` meets state it may not read ([Releases across machines](../explanation/joints/releases-across-machines.md) lists what each file does then). The one exception is the bridge release a below-floor refusal names (step 4), installed before this release has written to the weave. To go back otherwise, clone the project afresh with the older `rwv` into a weave the newer one has not run in.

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

Every release channel installs two executables side by side: `rwv`, and `rwv-each`, the bundled [`rwv each`](../reference/rwv-each.md) plugin. An upgrade by hand from a release archive copies both into the same directory; copying `rwv` alone leaves `rwv each` an [unknown verb](../reference/refusals.md#unknown-verb).

If you keep your own `rwv-each` at the path a channel installs the bundled one to (see [run a command across repos](./run-a-command-across-repos.md)), rename it to another verb before upgrading:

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

## 3. Migrate: `rwv doctor --migrate`

```bash
rwv doctor --migrate
```

It runs from anywhere in the weave, a workweave an older release made included: the first verb run inside such a workweave refuses, naming this command, and the command runs there. It is weave-wide: every project, every workweave, whatever shape their markers or workweave index are in. It takes no flag.

Until it has run, every command that writes refuses, naming it, in each workspace where a project has state of an earlier release. Once it has run, rwv 0.28.4 and earlier write nothing in any workspace of the weave: [Releases across machines](../explanation/joints/releases-across-machines.md#machine-local-state) says how to go back.

It prints one line per place it migrated, and one line, with the line that clears it, per place it left:

```text
[migrated] <arm>: <place>: <what it wrote>
[withheld] <arm>: <place>: <why>
[choice] <arm>: <place>
  <the line to run>
```

A `[choice]` is a value only you can give, such as how a branch accepts landings; the line to run follows it, with the choices spelled `<linear|merge|ff-only>`.

While an operation that an earlier release left stopped stands in any workspace, `--migrate` migrates nothing else anywhere in the weave, so that the release that wrote it can still end it. It names each one once, in the workspace that holds its record: end it there with that release, by its `--continue` or `rwv abort`, or, where that release can't be had, run the line printed, `rwv -C <workspace> abort --discard-unreadable-record`. That moves nothing back, lists what it leaves, and releases every workspace the operation held. A record or lease that nobody can read is named the same way.

**It all goes through, or rwv 0.28.4 goes on working in this weave as before, and the output names everything that holds it back.** What 0.28.4 can't read is written last, in every workspace or in none, so a run that is held back ends with:

```text
rwv doctor --migrate: <n> place(s) remain, listed above. Type it again once they are settled
Nothing was changed for rwv 0.28.4, which goes on working in this weave as before
```

Without that last line the weave is migrated but for the places listed, and this release works in it. Each place has beneath it the line that settles it, or what to put right: an `rwv.toml` that doesn't read, a rebase of git's own that is still open, a folder you may not write in. Do that for each, substituting a line's `<...>` value, then run `rwv doctor --migrate` again, until it exits 0. A workweave nobody needs holds the others back no longer once its folder is moved out of the folder it lies in; it is migrated when it is back. A kill anywhere in a run is finished by running it again: until then, where it fell between two workspaces, each of them is written by one of the two releases.

Where rwv can't tell which files of a checkout it wrote, it says so once and counts what differs from the commit as yours: before it writes there, it asks or keeps a restore point.

## 4. Below the floor

`rwv doctor --migrate` migrates what the floor release and later wrote. State only an older release wrote is refused before anything is written: every such place is listed, then each release that migrates one, the oldest first:

```text
choices:
  migrate it with rwv <bridge>: install rwv <bridge> and run
    <the line>
  then install this release again and run
    rwv doctor --migrate
```

Install the bridge release, run its line, then install this release again and run `rwv doctor --migrate`. The bridge is installed as step 2 says, with `VERSION=<bridge>` for the install script, and it is the one case where stepping to an older release is supported: it runs before this release has written to the weave. When several places name different bridges, step through them in the order listed, oldest first.

## 5. `rwv doctor --all`

```bash
rwv doctor --all
```

Run it from anywhere in the weave: it also reports the integration findings of the primary and of every workweave, each led by where it is. Run the line each finding prints until it reports no findings. These are standing findings: `rwv doctor` reports them for any weave, and an upgrade typically leaves a few:

- **A workspace an earlier release never aligned.** `rwv status` lists the project as `project unaligned`. `rwv update` records what the workspace aligns its members for, in the primary and in each workweave, and puts a member where the checked-out branch expects it; a member that would leave commits behind stays and is reported with the commands that keep them.
- **Generated files out of date with their generators.** A release that changes what an integration writes leaves `managed-file-drift`, and `derived-state-stale` where a lock or a manifest moved; `rwv doctor --fix` regenerates and `rwv materialize` re-derives, in the workspace they run in: once in the primary and once in each workweave. An inactive project's files are regenerated when it is next activated or fixed.
- **Any other finding.** Each has an entry under `rwv explain <kind>` and in [Doctor findings](../reference/doctor-findings.md).

## A project a newer rwv wrote

An `rwv` that meets a key, field or value it does not read in `rwv.toml` or `rwv.lock` refuses to load the project, naming it and saying it is a typo or was written by a newer rwv than the one running ([Releases across machines](../explanation/joints/releases-across-machines.md) states what an older rwv promises, and where it stops):

```text
rwv.toml takes no `linkk` in `[workweave]` at line 7 (did you mean `link`?): a typo, or written by a newer rwv than this one (<version>): upgrade, as "Upgrade to a new rwv on an existing weave" says; …
```

When another machine's newer rwv wrote the project, upgrade this machine's `rwv` (see [Install both binaries](#2-install-both-binaries)). Do not remove what it does not read: `rwv doctor --fix --drop-unknown-keys` removes every such key, and the next commit carries the loss to every machine. Every verb that writes the lock ([Formats](../reference/formats.md#the-verbs-that-write-the-lock) lists them) refuses a lock holding a field or value this rwv does not know, naming the same upgrade, and changes nothing.

A key listed in `rwv.toml`'s [`ignore-if-unknown`](../reference/formats.md#ignore-if-unknown) is read as absent rather than refused, but only by a release that reads the list; a release before it refuses `ignore-if-unknown` itself. Before any project you share lists a key, upgrade every machine that shares it to a release that reads the list.

## Related

- [Migrations](../reference/migrations.md) — every `rwv doctor --migrate` arm, the releases that wrote its state, and the floor
- [Doctor findings reference](../reference/doctor-findings.md) — `unmigrated`, `workweave-drift` and `unparseable-project`
- [File formats reference](../reference/formats.md) — `rwv.toml`, `rwv.lock` and `.rwv-workweave` schemas
- [Releases across machines](../explanation/joints/releases-across-machines.md) — what an older rwv does with what a newer one wrote
- [Reconcile repos with the lock](./reconcile-repos.md) — verifying lock alignment once formats are migrated
