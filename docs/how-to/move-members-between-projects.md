# Move members between projects

Use this to split a project in two, or to hand members to a project that
already exists. The members keep their roles and their pins; the clones stay
where they are.

```sh
rwv init tools --history linear
rwv member move github/acme/util --to tools --project app
```

The verb copies each entry from `app` into `tools` and removes it from `app`,
as one commit in each project repo: both are made, or neither. List every member
to move on one command line: they move together or not at all.

If a hook in either project repo refuses the commit, nothing has changed: fix
what it refused and run the same line again. An entry with a change in `rwv.toml`
that is not committed is refused too: commit it or undo it first.

A project that is not the one the weave root presents is not refreshed by the
move: `rwv activate <project>` refreshes the links and runs the install hooks.
A repo the destination already lists is refused, naming `rwv member remove`.
Tracker and issue migration are not part of the move.

See [`rwv member move`](../reference/cli.md).
