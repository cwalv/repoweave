# rwv adopt

## Purpose

Move projects of another weave into this one, with their member clones, and
re-point their workweaves at this weave. A project on a remote comes from `rwv
clone`; a lone clone from `rwv member add --adopt`. `adopt` is for a project
that already lives in another weave on this machine, whose local state (edits,
local branches, what it set aside, backups) is the reason not to clone it again.

For each project named:

1. **Member clones move.** Each clone is renamed to the same member path in this
   weave, so everything it holds comes with it, its own records and backups
   included.
   - A member this weave already holds a clone of, declared with the same url,
     keeps this weave's clone. The incoming clone is not moved and stays in the
     other weave, and `adopt` says so. This weave's clone must hold the commit
     the incoming `rwv.lock` pins (`adopt-pool-lacks-pin`).
   - A member that another project of the other weave also lists moves only
     when that project is adopted in the same run (`adopt-shared-member`).
   - A member the other weave never cloned stays missing; `rwv update --project
     <name>` clones it.
2. **The project repo moves** to `projects/<name>`, carrying its branch records,
   its workweave index and its state, unchanged.
3. **Workweaves are re-pointed.** Each workweave the project's index lists stays
   where it is. Its marker and its entry in the workweave index now name this weave, and every
   checkout in it is relinked to the clone that moved.
4. **Weave roots.** In the other weave, the root links into the project are
   removed, and `.rwv-active` is removed when it names the project. In this
   weave the project is activated when no project is active; otherwise only its
   per-project names are surfaced.

Everything is judged before anything moves. `adopt` writes its plan to
`.rwv-adopt` at this weave's root first, and removes it once everything has
moved. A run that stops partway leaves the plan, and `rwv adopt --continue`
finishes it from wherever things stand.

## Invocation

```
rwv adopt <weave>/projects/<name>...
rwv adopt --continue
```

- `<weave>/projects/<name>` — a project directory in another weave's primary.
  Several may be named, all from one weave; projects that share a member are
  adopted together.
- `--continue` — finish the adoption whose plan stands at this weave's root.

The destination is the weave `adopt` runs in: its primary, when run inside a
workweave.

## Output

One line per member that moved, per member left with this weave's clone, and
per project that moved, on stdout, then the activation's output when the
project is activated.

## Exit codes

- `0` — every project and clone moved, and every workweave was re-pointed.
- `1` — refused before anything moved (see the tokens below), or stopped
  partway with the plan kept for `--continue`.

## Examples

```
rwv adopt ~/old-weave/projects/tools
rwv adopt ~/old-weave/projects/tools ~/old-weave/projects/extra
rwv adopt --continue
```

## Common errors

- `adopt-source-not-a-project` — the argument is not `<weave>/projects/<name>`
  of another weave's primary.
- `project-dir-occupied` — this weave has a project of that name.
- `adopt-shared-member` — a project staying in the other weave lists a member;
  adopt both in one run.
- `adopt-pool-occupied` — the member's path here holds another repository, or a
  directory no project declares.
- `adopt-pool-lacks-pin` — this weave's clone lacks the incoming pin.
- `adopt-workweave-unverified` — a listed workweave does not verify; run `rwv -C
  <other weave> doctor --fix` first.
- `adopt-across-filesystems` — a clone sits on another filesystem.
- `adoption-in-progress` / `no-adoption-to-continue` — a plan stands, or none
  does.
