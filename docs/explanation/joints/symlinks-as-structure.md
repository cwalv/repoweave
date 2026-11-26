# Symlinks as structure

rwv creates symbolic links in two places: a `[workweave]` `link = [...]` entry, and the
surfacing of a project's owned files at a weave root. Neither is a
space-saving convenience. In each, the link *is* the fact some other part of
rwv later reads off the disk, and a link that failed to appear is not a
degraded workspace — it is a workspace that lies about what it contains.

That is the seam this page describes: the on-disk shape carries meaning, so
what may be written at those paths is not a free implementation choice. It
constrains every platform rwv runs on, and it is the reason the Windows
question has one answer rather than a menu.

## The link is the classification

A surfaced file is a link because rwv reads it back as one: doctor's surfacing
check asks the filesystem what is at each weave-root name, and activation's
cleanup removes exactly the links that point into `projects/`. There is no
field, no marker file, and no manifest entry to consult; the link is the
record.

The surfacing links are structural in a second sense too. A surfaced file is a
write-through path: an ecosystem tool that writes `Cargo.lock` at the weave
root must land those bytes in `projects/<project>/Cargo.lock`, which is the
copy under version control. Something other than a link at that path is a
second copy of a tracked file that nothing reconciles.

## What follows: a substitute is not a degradation

Because the classification is a read of the on-disk shape, anything written at
those paths that is not a symlink is read as the other thing. That turns every
"fall back to X" proposal into a correctness question rather than a
convenience/cost trade-off, and it closes three of them outright.

### Copies are closed

A copy at a surfacing path takes the writes meant for the tracked file under
`projects/`, which never sees them, and nothing tells the operator which of
the two is real.

### Hardlinks are closed

Two independent reasons, and the first one is rwv's own machinery.

rwv publishes owned files by atomic replace — write a sibling temp, `rename`
over the target (`durable_file::replace`). `rename` replaces the directory
entry; it does not write through to the inode. Every other name hardlinked to
the old inode keeps pointing at the *previous* contents, silently and with no
error anywhere. rwv would orphan its own links as a routine consequence of
writing a file correctly.

Second, hardlinks cannot name directories at all, so any directory-valued
surfacing entry is out of reach by construction. A hardlink strategy could at
best cover part of the sites, which means shipping two mechanisms and two
behaviors to test.

(rwv's exclusive publish of its records and claims does make a hard link, and
that is not an exception to this. It links a staged temp into place to get an
atomic exclusive publish and immediately removes the temp, so the link exists
for the duration of one call and no second name survives it. Where the
filesystem makes no hard link, a rename that refuses an occupied target does
the same job.)

That orphaning is exactly what makes a hardlink safe where rwv does use one:
sharing a `reference` repo's read-only files between two workspaces' checkouts
of it. There nothing reads the link as a fact, and an update in one workspace
must *not* reach the other. rwv shares files that way only on a platform where
the VCS is known to replace a file rather than write into it, so the other
name keeps the old contents, as it should.

### Warn-and-continue is closed

A link that could not be created is a missing structural fact, and every
consumer reads its absence as a different, well-formed state: an absent
surfacing link looks like a project that does not declare that file. A warning
on stderr, followed by a success exit, hands the operator a workspace that will
misbehave later somewhere else.

The rule is refusal at the first failed link, carrying what to do about it.

## Windows

Windows gets full symlink parity: `rwv` creates real symbolic links there, with
no fallback mechanism of any kind. One mechanism, one set of semantics, one
behavior to test.

The cost is a precondition. Creating a symbolic link succeeds for a process
holding the symbolic-link privilege (an elevated process, in practice), or on a
machine with **Developer Mode** enabled. Developer Mode is not a privilege rwv
can request or scope to itself: it is a machine-wide policy an administrator
sets once. So the precondition is stated to the operator when it is not met,
and it is stated as the two things a person can actually do — enable Developer
Mode, or run elevated.

### The kind decision

This is the part a Unix reader cannot see. A Unix symlink takes a target and a
link path and nothing else. Windows has a file link and a directory link, and a
link created with the wrong kind is broken: a file link whose target is a
directory does not resolve as a directory.

So **every place rwv creates a symlink is a place where a directory-vs-file
decision is being made**, whether or not the decision is visible. The
rule: every site classifies the source path on disk. A directory yields a
directory link, and anything else — including a path that does not exist yet —
yields a file link.

The absent case is not a guess about the unknown. Surfacing creates dangling
links so that a lock file an ecosystem tool has not written yet lands in the
project directory when it appears, and those are files. (A tool that renames
its first lock over the dangling link leaves a real file instead, which the
next verb that may write takes into the project — see
[the weave root](./weave-root.md).) What
the rule genuinely cannot cover is a target that changes kind after the link
was made; that is a broken link on Windows and a working one on Unix, and no
creation-time rule reaches it.

## Related concepts

- [weave-root](./weave-root.md) — why the weave root is a presentation view rather than a repository.
- [file-ownership](./file-ownership.md) — Axis 1 (surfacing) and Axis 2 (content ownership) behind surfaced links.
- [clone-topology](./clone-topology.md) — why member-repo checkouts in workweaves are git worktrees rather than symlinks.
