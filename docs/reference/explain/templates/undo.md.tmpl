# rwv undo

## Purpose

Take back a verb that finished: every branch, checkout, branch record and file
it changed goes back to how it was before it, in every repo, or nothing does.
`rwv abort` is for a verb that stopped part way; `rwv undo` is for one that is
done.

```sh
rwv undo                 # the newest verb this workspace ran
rwv undo --list          # every entry of the operation log, newest first
rwv undo <entry>         # one of them, by its id
rwv undo --dry-run       # what it would do, and what is in the way
```

An undo is itself an entry of the log. `rwv undo <that entry>` takes the undo
back, which does the verb again.

### What it needs

`rwv undo` works from the operation log, `.rwv/log/` in the primary. Only an rwv
built with the `jj-engine` feature writes one, for the verbs it runs itself. Any
other rwv refuses (`no-operation-log`). Entries are kept for 30 days.

- **Undone:** `lock`, `land`, `sync`, `cherry-pick`, `pull`, `update`, `switch`,
  `branch`, `integration`, `workweave create`, `delete` and `set-*`, and `member
  move`, `pin`, `set-*`, `split-branch` and `remove`.
- **Not undone**, with an entry that says so and why: `clone`, `init`, `adopt`,
  `leave`, `member add`, `member place` and `member remove --delete`, which make,
  move or remove a whole clone; `workweave --claude-hook`; `activate --update`,
  where that moves a checkout; `doctor --fix` and `doctor --migrate`.
- **No entry**, and an undo takes no notice of them: `fetch`, `push`, a plain
  `activate`, `materialize`, `setup claude` and `restore-point`.

### Which entry

Without an id: the newest finished entry this workspace ran that changed
something, is not taken back, and is not an undo. A landing with `--retire`
removes the workspace it ran in. Where such a verb is newer than the newest one run
here, the undo refuses (`undo-ambiguous`) and prints the `rwv undo <id>` for each: in
the primary for any of them, in a workweave for one that changed a branch checked out
there. Everything else, an undo included, is named by its id. Where the newest is of a
verb that is not undone, the undo does not go past it on its own: it refuses
(`not-undone`), names that verb, and prints the `rwv undo <id>` for the one
before. Where nothing is left, the
refusal (`nothing-to-undo`) names the newest entry that changed something here,
if another workspace ran one.

The first line printed names the verb, when and where it ran, and its entry.

### What goes back

- Each branch and each checkout, with the files. Edits in files the undo does
  not change stay.
- Each branch record, workspace state and marker, the workweave's place in the
  index, and an `rwv.lock` the verb wrote without committing it.
- A checkout the verb removed is made again, on its branch, with the edits it
  held. One the verb made is removed, unless it holds edits. Edits typed there
  while the undo runs are kept as a restore point, and undoing that undo brings
  them back. Files git ignores there go with it, and nothing keeps them; the
  undo and its dry run name the first few.
- Commits made since, on a branch of the workspace the verb ran in, go along as
  copies. Undoing that undo brings them forward again.

The commits taken off a branch stay in the repo for as long as the entry does.

### What it leaves, and says so

- **Another workweave that holds the commits taken out.** It is named and left
  as it is. Its next landing brings them back, and says so, naming the entry that
  took them out.
- **What integrations generated**, such as a root manifest or `node_modules/`.
  It stays as it is, also where the verb was the first to make it. `rwv
  materialize` brings it up to date.
- **Ignored files, and files at the root, of a workweave made again.** They went
  with it. The undo names the first few of the ignored ones. `rwv materialize`,
  run there, makes again those rwv writes.
- **Edits of a checkout that was made again since.** That checkout stays as it is.
  The undo names the restore point that has the edits.
- **Files at the root of a workweave the verb made.** They keep its directory
  there. The undo names them: they are to go before a workweave is made there
  again.
- **A record that was in conflict before the verb.** It stays as it is.
- What a remote has. A push is not undone, and a fetch has no entry.
- **Commits a landing took in from the target's upstream.** They go off the
  target with the rest, and the remote keeps them. The undo says that the target
  is behind its upstream again, by how many commits.

### When it refuses

All of it is judged before any repo is written. One thing in the way refuses the
whole undo (`undo-blocked`), and the refusal names every repo that has one, with
what clears it, and each verb run since that is not undone:

- a branch holds something newer than the verb left there: a later landing, or a
  commit in the target. Each such commit is named. Undo a later verb first.
- a file the undo changes holds an edit;
- a commit it would take off a branch is on a remote's copy of a branch: others
  may have it, and the next pull would bring it back. The remote's copy of the
  workspace's own branch does not count. Undoing a `pull` or an `update
  --remote` is not held up by this: what those brought is the remote's, and the
  next one brings it again. Nor is a landing, by the commits it took in from the
  target's upstream;
- another checkout is on a branch the undo deletes, or stopped in a rebase or
  merge;
- a file rwv keeps, or `rwv.lock`, was changed since.

For a landing that others have, or that has commits on top, the refusal lists the
landing's own commits in each repo, and how to take them out by hand: revert them
in a new workweave and land that.

An entry that is not finished refuses (`unfinished-verb`): `rwv abort` or the
verb's own `--continue` ends it. An entry taken back already refuses
(`already-undone`), naming the entry that did it. One that another release wrote
and this one cannot read refuses too (`unreadable-log-entry`). An abort is not undone
(`undo-of-an-abort`): run the verb again, and where it stops, the restore point
the refusal names brings your files back.

### When it is cut short

A failure part way takes back what was done, and says so (`undo-failed`). After
a kill, `rwv undo` run again finishes the undo, or takes it back where something
new is in the way; it says which, and undoes nothing else in that run. Any other
rwv command that writes in the weave does the same first. What you put in a
checkout an undo was cut short making stays as it is: finishing the undo writes
the files still missing beside it, and names that checkout; where the undo has
to be taken back instead, that is refused until you move your files out.

## Flags

| Flag | Effect |
|---|---|
| `<entry>` | The entry to take back, by the id `rwv undo --list` prints |
| `--list` | Print every entry, newest first: its id, when and where it ran, the command, and whether it is done, stopped, not undone and why, or taken back and by which entry |
| `--dry-run` | Judge the undo and print what it would do, and change nothing. It refuses where the undo would |

## Exit status

`0` when the entry was taken back, when an undo cut short was settled, and for
`--list` and `--dry-run`. `1` for a refusal or a failure; then every repo is as it
was, unless the message says that something is left to settle.
