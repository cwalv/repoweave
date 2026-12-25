# Bring a project in from another weave

A project that lives in another weave on this machine can become part of this
one without being cloned again. Its member clones move, so what they hold that
no remote has comes with them: uncommitted edits, local branches, what you set
aside, and the restore points rwv kept.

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
uses its own clone. The incoming one stays where it is, with everything in it,
and `adopt` prints the command that removes it:

```text
rwv adopt: github/acme/lib: this weave's clone serves it; the incoming clone at /home/me/old-weave/github/acme/lib stays. Once you need nothing in it, `rm -rf /home/me/old-weave/github/acme/lib` removes it
```

Look through it before you run that: files git ignores, such as a `.env`, are
only there. Where this weave's clone borrows objects from it, as one made with
`git clone --shared` does, it must not be removed as it stands, and `adopt` says
so and prints no command. It prints none either where the other weave reaches
the clone through a link, which it names: the clone may be in use elsewhere.

The incoming clone must hold nothing this weave's clone lacks: the
commit `tools`'s `rwv.lock` pins, every branch, no uncommitted edit, nothing
set aside. Otherwise `adopt` refuses before anything moves
(`adopt-pool-differs`) and names what is missing. Bring it across, or let it
go from the incoming clone, then run `rwv adopt` again. A workweave of `tools`
that links to the incoming clone refuses too (`clone-topology`): land and
retire it first. A path here that holds a different repository refuses as
`adopt-pool-occupied`.

Where the two weaves share the clone, because a link in the other one leads to
the clone here, there is nothing to bring across and nothing to remove. The
clone stays, with everything in it, and so does the link:

```text
rwv adopt: github/acme/lib: /home/me/old-weave/github/acme/lib leads to this weave's clone, which serves it and stays
```

## Projects that share a member

A clone two projects of the other weave both list moves only with both of
them, so adopting just one refuses (`adopt-shared-member`). Name both:

```bash
rwv adopt ~/old-weave/projects/tools ~/old-weave/projects/extra
```

## Weaves on different filesystems

Each clone moves by a rename where it can. Where the two weaves sit on
different filesystems, `adopt` copies the clone instead, reads the copy back
against the original, and removes the original only once the two agree.

## If it stops partway

`adopt` judges everything before it moves anything, then records itself as an
operation in progress: this weave holds its record, and the other weave and
each workweave of the project hold a lease on it. If a run stops partway, for
example because a directory could not be written, fix the cause and finish it:

```bash
rwv adopt --continue
```

or put everything back where it was:

```bash
rwv abort
```

Either runs from this weave, the other weave or a workweave of the project.
Until one of them does, other verbs in those places refuse as
`op-in-progress`. Run `rwv doctor --fix` in the other weave first if any of its
workweaves no longer verifies (`adopt-workweave-unverified`).
