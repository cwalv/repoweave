# rwv resolve

## Purpose

Print the root of the workspace the invocation resolves to: the primary weave
root, or the workweave root when run inside a workweave. It reads only, apart
from the reconcile step every verb runs first: when a workweave's marker or
index disagrees with the other two records of it, that step restores it and
announces what it restored on stderr as `rwv: ...`. It is the way to ask which
workspace a verb run from here would act on.

## Invocation

```
rwv resolve
rwv -C <path> resolve
rwv -w <project>--<name> resolve
```

- The walk is the one every verb runs: up from the working directory, or from
  `-C <path>`, to the first workweave marker or weave root.
- `-w <project>--<name>` names a workweave from anywhere; the output is that
  workweave's root.
- The walk stops at the home directory: a starting directory inside `$HOME`
  never resolves to a root above `$HOME`.
- With no workspace above the starting directory it refuses (`no-weave-root`).
- A root that carries both `.rwv-active` and `.rwv-workweave` is refused,
  naming both files and `rwv doctor --fix`.
- A project repository whose VCS tool is missing or unsupported refuses as
  every repository-driving verb does.

## Exit codes

- `0` — the root was printed on stdout.
- non-zero — `no-weave-root`, a root carrying both identity files, or a
  missing or unsupported VCS tool; the refusal is printed on stderr.

## Examples

```bash
cd "$(rwv resolve)"          # go to the root of the workspace you are in
rwv -C ~/scratch resolve     # check where a probe directory resolves
```
