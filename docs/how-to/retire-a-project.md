# Retire a project

A project's life ends: its work moves to another project or another home,
or it simply stops. `rwv retire` reduces it to a pointer. Its history stays in
`projects/<project>/`, its `README.md` names where the work went, and the
weave stops carrying its members.

## Before you retire

Land or delete every workweave of the project. `rwv retire` refuses while one
is recorded, and prints the `rwv workweave delete` for each.

Commit or move anything uncommitted in the project repo. Export a tracker's
local data into the history: files the project's VCS ignores are not in the
history the retire keeps, so the retire refuses on them until they are
exported, or until `--keep-ignored` says to leave them on disk.

Publish what you keep from each member. The retire removes every member clone
no other project names, and refuses a clone holding edits, ignored files, or
anything no remote has: a local branch, a tag, set-aside edits, rwv's own
backups.

## Retire it

Name where the work continues. Use `--to-project` for a project of this
weave and `--to-url` for a location elsewhere; both repeat. Use
`--no-successor` when the work continues nowhere:

```
rwv retire app --to-project successor
```

The retire commits `retire app` in `projects/app/`. `rwv.toml` becomes a
`[retired]` table naming the successors and the members it had, with every
integration off. `README.md` becomes the pointer, and `rwv.lock` and what the
integrations wrote are removed. Then the member clones go. If the weave root
presented the project, nothing is presented afterwards:

```
rwv activate successor
```

A retire stopped after its commit (killed, or refused at a clone) is
finished by running `rwv retire app` again. Every other verb that names a
retired project refuses as `project-retired` and says where its work went. To
undo a retire, revert its commit in the project repo.
