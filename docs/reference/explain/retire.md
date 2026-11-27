# rwv retire

## Purpose

Reduce a project to a pointer once its life ends. Its history stays where it
is, and the weave stops carrying it: the project repo gains one commit that
turns `rwv.toml` into a `[retired]` table and `README.md` into a note naming
where the work went, and each member clone no other project names is removed.

`rwv retire` runs in the primary weave, never in a workweave.

### What it refuses

Everything is judged before anything moves:

- A workweave of the project still recorded (`project-has-workweaves`):
  land or delete each first; the refusal prints each `rwv workweave delete`.
- An operation in progress, or a landing claim (`op-in-progress`,
  `state-claim-held`).
- Uncommitted changes or untracked files in the project repo (`edits`
  `dirty`).
- Files the project's VCS ignores that rwv did not write, such as a
  tracker's local database (`ignored-files-held`). They are not in the
  history the retire keeps, so a tracker is exported into the history first;
  `--keep-ignored` retires leaving them on disk.
- In each member clone the retire removes: edits or untracked files, files
  its VCS ignores (`ignored-files-held`, unless `--discard-ignored`), and
  anything no remote is confirmed to hold, including local branches, tags,
  set-aside edits and rwv's own backups
  (`dropped-repo-has-unique-commits`, unless `--discard-unpublished`).
- A `--to-project` naming no project of this weave, or the project itself,
  and a `--to-url` that is a path rather than a url.

### What it leaves

1. Where the weave root presents the project, its weave-root links and
   managed regions are taken down and `.rwv-active` is cleared, so no project
   is presented; `rwv activate <successor>` selects one.
2. One commit of the project repo: `rwv.toml` lists no members, turns every
   integration off, and records `[retired]` with `to` (each successor) and
   `members` (the members it had); `README.md` says the project is retired
   and where its work continues; `rwv.lock` and what the integrations
   authored are removed. The commit's subject is `retire <project>`.
3. Each member clone no other project names is removed. One another project
   names stays on disk, said so.

A run killed after the commit leaves the project retired with clones
standing; `rwv retire <project>`, run again, reads the members from
`[retired]` and removes what is left under the same judgments. Without a
successor spelling it finishes; with one, it must match what was recorded.

Afterwards every verb that acts on the project refuses as `project-retired`,
naming the successors. `rwv doctor` has nothing to report for it. A retire is
undone by reverting its commit in the project repo.

## Invocation

```
rwv retire <project> (--to-project <name> | --to-url <url>)... | --no-successor
               [--keep-ignored] [--discard-ignored] [--discard-unpublished]
```

- `--to-project <name>` — a project in this weave the work continues in.
  Repeatable.
- `--to-url <url>` — a location elsewhere the work continues at; `file://`
  for a local one. Repeatable, and combines with `--to-project`.
- `--no-successor` — the work continues nowhere.
- `--keep-ignored` — retire although the project directory holds files its
  VCS ignores, leaving them on disk.
- `--discard-ignored` — remove member clones with the files their VCS
  ignores.
- `--discard-unpublished` — remove member clones with what no remote is
  confirmed to hold, each listed before its clone goes.

## Output

Progress on stderr: each integration's stripped files, `rwv retire:
committed the retirement of <project>`, `rwv retire: removed <clone>` per
clone, and `rwv retire: project <project> is retired` with where its work
continues.

## Exit codes

- `0` — the project is retired and its clones are removed.
- `1` — a refusal; nothing moved, or, where the commit was made, the clones
  left are removed by running it again.

## Examples

```
rwv workweave delete feat --project app
rwv retire app --to-project successor
rwv activate successor
```
