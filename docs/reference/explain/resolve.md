# rwv resolve

## Purpose

Print the root of the workspace the invocation resolves to: the primary weave
root, or the workweave root when run inside a workweave. It reads and writes
nothing else, so it is the way to ask which workspace a verb run from here
would act on.

## Invocation

```
rwv resolve
rwv -C <path> resolve
```

- The walk is the one every verb runs: up from the working directory, or from
  `-C <path>`, to the first workweave marker or weave root.
- With no workspace above the starting directory it refuses (`no-weave-root`).

## Examples

```bash
cd "$(rwv resolve)"          # go to the root of the workspace you are in
rwv -C ~/scratch resolve     # check where a probe directory resolves
```
