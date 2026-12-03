# Format compatibility rules

> **Implementation, not interface.** Nothing in this document is a stable
> surface: the structures described here may change without notice, and
> operating on them directly — with shell tools, file edits, or git commands
> against rwv-managed state — is not supported. Operations on or between
> workweaves go through rwv verbs. If you need an operation no verb provides,
> that is a UX gap: file it rather than working around it at the file level.

What a change to `rwv.toml` or `rwv.lock` must keep true so that an older rwv
reading what a newer one wrote never reads it as saying less. The operator-side
statement is [Releases across
machines](../explanation/joints/releases-across-machines.md); this page is what
binds the release that adds, renames or retires a key.

## The three key rules

- **A key's meaning is frozen.** A release that wants a key to mean something
  new adds a new key. It never gives an existing key, or a value of one, a new
  meaning: an older rwv would read the new meaning as the old one.
- **A key goes on the list only when ignoring it is safe.** A key added after
  the first release that reads `ignore-if-unknown` is listed only when an older
  rwv that ignores it still does what the operator meant. A key whose absence
  loosens what rwv guards is never listed, so an older rwv refuses it.
- **Retired names are never reused.** An rwv that still reads a retired name
  reads it with its old meaning.

## `IGNORABLE`

`IGNORABLE` (`src/manifest/ignore_list.rs`) holds, by schema path, the keys
this release writes that an older one may read as absent. It is empty: no key
is listed yet. The contract a path on it carries:

- the key is newer than the first release that reads `ignore-if-unknown`;
- an older rwv that reads it as absent keeps the operator's intent;
- every manifest-writing verb lists each one present, and a verb that
  writes `rwv.toml` leaves the list naming exactly the keys present that are
  safe to ignore;
- adding the first entry breaks every reader older than the first list-reading
  release once, since such a release refuses `ignore-if-unknown` itself, so the
  floor review names the oldest release in use before one is added.

A value this rwv has no spelling for, under a key it knows, is never ignorable:
a list entry names a key, and a key whose value changed meaning is rule one.

## The lock-field rule

`rwv.lock` is strict at both levels and has no ignore list: its fields are
derived from the members, so an rwv that does not know a field cannot keep it
current. A release therefore adds a lock field only while `rwv.toml` holds a key
older releases refuse. Then any project an older rwv can load has a lock it can
read, and the lock's own refusal is the second line, not the first.

Every lock read that feeds a write refuses a newer or damaged lock; the verbs
are listed in [Formats](../reference/formats.md#the-verbs-that-write-the-lock).
Only `rwv lock` and `rwv lock --commit` write a damaged lock afresh, because
they recompute every pin from the checkouts. A read-only audit of a lock at
another commit reports rather than refuses.
