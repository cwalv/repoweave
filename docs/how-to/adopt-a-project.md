# Bring a project in from another weave

A project that lives in another weave on this machine can become part of this
one without being cloned again. Its member clones move, so what they hold that
no remote has comes with them: uncommitted edits, local branches, what you set
aside, and the backups rwv kept.

Name the project's directory in the other weave, from this weave:

```bash
rwv adopt ~/old-weave/projects/tools
```

```text
rwv adopt: github/acme/lib: moved from /home/me/old-weave/github/acme/lib
rwv adopt: project tools: moved from /home/me/old-weave/projects/tools
```

The project repo moves to `projects/tools` with its branch records and its
workweaves. Each workweave keeps its directory and now belongs to this weave:
`rwv workweave list --project tools` lists it here, and verbs run inside it
answer from here. If no project is active here, `tools` becomes the active
project; otherwise it is added beside the active one, and `rwv activate tools`
selects it. In the other weave, the root links into `tools` are removed, and so
is its `.rwv-active` if it named `tools`.

## When this weave already has the member

If a project here already has `github/acme/lib` from the same url, this weave
keeps its own clone and the incoming one stays in the other weave:

```text
rwv adopt: github/acme/lib: this weave's clone serves it; the incoming clone stays at /home/me/old-weave/github/acme/lib
```

This weave's clone must hold the commit that `tools`'s `rwv.lock` pins.
Otherwise `adopt` refuses before anything moves (`adopt-pool-lacks-pin`) and
names the incoming clone that holds it. Bring that commit across, or publish
it where `rwv update` fetches it, then run `rwv adopt` again. A path here that
holds a different repository refuses as `adopt-pool-occupied`.

## Projects that share a member

A clone two projects of the other weave both list moves only with both of
them, so adopting just one refuses (`adopt-shared-member`). Name both:

```bash
rwv adopt ~/old-weave/projects/tools ~/old-weave/projects/extra
```

## If it stops partway

`adopt` judges everything before it moves anything, and records its plan in
`.rwv-adopt` at this weave's root first. If a run stops partway, for example
because a directory could not be written, fix the cause and finish it:

```bash
rwv adopt --continue
```

Every step checks where things stand before it acts, so `--continue` picks up
wherever the run stopped. A second `rwv adopt` refuses until then
(`adoption-in-progress`).

Both weaves must be on one filesystem, since each clone moves by a rename
(`adopt-across-filesystems`). Run `rwv doctor --fix` in the other weave first if
any of its workweaves no longer verifies (`adopt-workweave-unverified`).
