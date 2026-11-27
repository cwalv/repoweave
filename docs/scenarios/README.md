# Scenarios

A scenario is a user story held next to what rwv does about it today and what
it is wished to do. Each file has four sections:

- **Intent**: what the operator is trying to do, in a few lines.
- **Today**: a transcript of the real commands against the current binary, with
  what rwv printed and every non-zero exit. A test drives these commands in a
  hermetic fixture and holds its recording equal to the transcript, so the
  section fails the suite when rwv's behavior or words drift from it.
- **Target**: the same intent in the surface it is wished to have.
- **Gaps**: what stands between the two, one entry per missing capability,
  named by a slug. A gap's tracker entry is kept beside the project's design
  record, not in these files.

The tests are `tests/docs/scenarios_test.rs`, one per file, built on
`tests/common/scenario_doc.rs`. When a verb's output changes the test fails with
both texts; run it with `RWV_BLESS_SCENARIOS=1` to rewrite the Today block from
the recording and review the diff. A hand step that is not a command (an edit
made elsewhere) is a `#` line in the transcript.

When a gap ships, the Target text moves into the how-to that teaches the verb,
the Today transcript is re-blessed to show it, and the scenario shrinks to a
pointer to that how-to: a wish becomes a shipped behavior and then a
regression record in one file.

These files are not part of the published book: a Target describes a surface
that does not exist.

- [A parent rewritten under a seat](parent-rewritten-under-a-seat.md)
- [Move a weave directory](move-a-weave-directory.md)
- [Switch a JavaScript project from npm to pnpm](npm-and-pnpm-rivals.md)
- [Keep working on a host that cannot run an integration's install](install-false-without-a-toolchain.md)
- [Another tool moves HEAD while a landing is parked](foreign-tool-moves-head-in-a-parked-land.md)
- [Environment branches, end to end](environment-branches-end-to-end.md)
- [Machine bootstrap with a seed project](machine-bootstrap-with-a-seed-project.md)
- [Fold an existing project in](fold-an-existing-project-in.md)
- [Retire a project to a pointer](retire-a-project-to-a-pointer.md)
- [Split a project in two](split-a-project.md)
