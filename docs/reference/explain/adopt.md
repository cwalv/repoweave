# rwv adopt

## Purpose

Move projects of another weave into this one, with their member clones, and
re-point their workweaves at this weave. A project on a remote comes from `rwv
clone`; a lone clone from `rwv member add --adopt`. `adopt` is for a project
that already lives in another weave on this machine, whose local state (edits,
local branches, what it set aside, restore points) is the reason not to clone it again.

`adopt` is an operation: its record is written at this weave's root, and the
other weave and each of the project's workweaves hold a lease on it, so no
other verb changes them while it runs. A run that stops partway is finished by
`rwv adopt --continue` or put back whole by `rwv abort`, from either weave or a
workweave.

For each project named:

1. **The other weave lets go.** Its root links into the project are removed, and
   its `.rwv-active` when it names the project.
2. **Member clones move.** Each clone moves to the same member path in this
   weave, so everything it holds comes with it. A rename moves it; where the two
   weaves are on different filesystems, the clone is copied, the copy is read
   back against the original, and only then is the original removed.
   - A member this weave already holds a clone of, declared with the same url,
     keeps this weave's clone. The incoming clone must hold nothing this weave's
     clone lacks (`adopt-pool-differs`), and no workweave may link to it
     (`clone-topology`). It stays where it is, with everything in it: `adopt`
     names it and, for when you need nothing in it, the command that removes it.
     Where this weave's clone borrows objects from it, or a link leads to it,
     `adopt` says that instead and prints no command. Where the link leads to this
     weave's clone, the two are one: the clone and the link stay as they are, and
     neither refusal applies.
   - A member that another project of the other weave also lists moves only
     when that project is adopted in the same run (`adopt-shared-member`). Where
     a project that stays cannot be read, or a link leads to the clone in a third
     weave, the adoption refuses the same way and names the file or the link.
   - A member the other weave never cloned stays missing; `rwv update --project
     <name>` clones it.
3. **The project repo moves** to `projects/<name>`, carrying its branch records,
   its workweave index and its state, unchanged.
4. **Checkouts are relinked.** Every linked checkout of a moved clone, in each
   workweave, is pointed at the clone where it now stands.
5. **Workweaves are re-pointed.** Each workweave the project's index lists stays
   where it is; its marker and its entry in the workweave index now name this
   weave.
6. **This weave's root.** The project is activated when no project is active;
   otherwise only its per-project names are surfaced.

`rwv abort` walks the same steps back: this weave's links, the workweaves'
pointers, the clones, the project repo, then the other weave's selection and
links.

## Invocation

```
rwv adopt <weave>/projects/<name>... [--json]
rwv adopt --continue [--json]
```

- `<weave>/projects/<name>` — a project directory in another weave's primary.
  Several may be named, all from one weave; projects that share a member are
  adopted together.
- `--continue` — finish the adoption in progress, from the plan its record
  holds.

The destination is the weave `adopt` runs in: its primary, when run inside a
workweave.

## Output

One line per member that moved, per member left with this weave's clone, and
per project that moved, on stdout, then the activation's output when the
project is activated.

`rwv adopt --json` (and `rwv adopt --continue --json`) prints one envelope once
the adoption is done, and what its steps print goes to stderr: the `source`
weave; each of the `projects` with the directory it came `from` and the one it
is in now (`to`); each of the `members` with the `clone` this weave now holds
for it (`moved`, the incoming clone moved here; `kept`, this weave's own, the
incoming one left where it stood; or `shared`, this weave's own, which the other weave
reached through a link) and where the incoming clone stood (`from`); the
`workweaves` re-pointed at this weave; and the project the adoption
`activated`, absent where one was active already.

Schema:

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.2/docs/reference/schemas/adopt.json (`rwv explain adopt --schema` prints it in full)

## Exit codes

- `0` — every project and clone moved, and every workweave was re-pointed.
- `1` — refused before anything moved (see the tokens below), or stopped
  partway with the operation recorded for `--continue` or `rwv abort`.

## Examples

```
rwv adopt ~/old-weave/projects/tools
rwv adopt ~/old-weave/projects/tools ~/old-weave/projects/extra
rwv adopt --continue
rwv abort
```

## Common errors

- `adopt-source-not-a-project` — the argument is not `<weave>/projects/<name>`
  of another weave's primary.
- `project-dir-occupied` — this weave has a project of that name.
- `adopt-shared-member` — a project staying in the other weave lists a member;
  adopt both in one run.
- `adopt-pool-occupied` — the member's path here holds another repository, or a
  directory no project declares. Where the path is another member here, a
  clone of a different url than the incoming one, one path cannot hold both:
  `rwv -C <other weave> member place <path> --project <project>` moves the
  incoming member to where its url places it, then adopt again.
- `adopt-pool-differs` — the incoming clone holds something this weave's clone
  lacks.
- `clone-topology` — a workweave links to an incoming clone that this weave's
  clone serves in place of; land and retire it first.
- `adopt-workweave-unverified` — a listed workweave does not verify; run `rwv -C
  <other weave> doctor --fix` first. Where its registered directory is gone, run
  `rwv doctor --fix` inside it if it moved, which records it where it stands, or
  `rwv -C <other weave> workweave delete <name> --project <project>` if it is
  gone; then adopt again.
- `op-in-progress` — an operation holds one of the weaves or workweaves.
