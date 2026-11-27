# Move members between projects

Use this to split a project in two, or to hand members to a project that
already exists. The members keep their roles and their pins; the clones stay
where they are.

```sh
rwv init tools --history linear
rwv member move github/acme/util --to tools --project app
```

The verb copies each entry from `app` into `tools` and removes it from `app`,
as one commit in each project repo, the destination's first. List every member
to move on one command line: they move together or not at all.

If a commit is refused, for example by a hook in a project repo, the verb stops
and names the two ways on:

```sh
rwv member move --continue   # finish it once the cause is fixed
rwv abort                    # put both projects back as they were
```

A project that is not the one the weave root presents is not refreshed by the
move: `rwv activate <project>` refreshes the links and runs the install hooks.
A repo the destination already lists is refused, naming `rwv member remove`.
Tracker and issue migration are not part of the move.

See [`rwv member move`](../reference/cli.md#rwv-member-move-repo--to-project).
