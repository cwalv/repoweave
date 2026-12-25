# Test quality

> **Implementation, not interface.** Nothing in this document is a stable
> surface: the structures described here may change without notice, and
> operating on them directly — with shell tools, file edits, or git commands
> against rwv-managed state — is not supported. Operations on or between
> workweaves go through rwv verbs. If you need an operation no verb provides,
> that is a UX gap: file it rather than working around it at the file level.

Standard for writing, reviewing, and deleting tests in this repo — the
companion to [code-style.md](code-style.md), which governs source. Read it
before adding a test, before trusting one in review, and before deleting
one.

The suite is deliberately accretive by default: every change lands with
pinning tests. This document is the counterweight — what a test must
evidence to enter the suite, what marks one as low-signal once here, and
when deletion is the correct outcome rather than vandalism.

## What a test is for

A test pins a promised behavior so that the defect it guards reddens it.
Every test must be able to answer two questions at review:

1. **Which defect does this catch?** Named concretely — inputs, state, and
   the wrong outcome — not "covers function X".
2. **What shows it still catches it?** Mutation evidence (below), recorded
   when the test lands.

A test that cannot answer both is decoration, whatever it asserts.

## Where a test lives

Three homes, and which one is forced by what the test reaches rather than
by how large the module has grown:

- **An inline `#[cfg(test)]` module beside the source** — the only home for
  a test whose subject the module does not export. A child module sees its
  parent's private items; nothing outside the crate does.
- **`tests/`** — a test that drives the shipped binary, or one that reaches
  only the library's `pub` surface. These link the library target and get
  the dev-dependency set; neither binary target is visible to them.
- **A sibling file declared `#[cfg(test)] mod tests;`** — the option that
  looks free. It is not, and the next section is why.

**Size is not a reason to move.** `src/sync.rs` carries a large block of
tests inside a large file, and they stay there: most of its tests name an
item the module does not export — private module-level items and associated
functions, each the subject of the test that names it. Relocating them means
exporting every one of those private items so that a test can watch. This
crate spends visibility deliberately — `src/main.rs` is a logic-free shim
exactly so a consent-token constructor can stay `pub(in crate::cli)` — and a
test is not what it is spent on.

**The integration-shaped tests are the ones that cannot move.** Every test
in that module which builds a real git topology reaches a private subject;
the minority that compile from `tests/` are string and enum round-trips and
a rendered-line check. "Move the integration-shaped half out" inverts under
measurement — what it would leave inline is the unit-shaped half. Even that
minority is not a byte-for-byte relocation: a test written inside the crate
spells its own modules `crate::`, which no external target resolves.

### Moving a module out of its host file changes what the gates read

`before_test_module` in `src/bin/generate-explain.rs` defines test scope as
an inline `#[cfg(test)]` that opens a body. A `#[cfg(test)] mod tests;`
declaration is deliberately not a boundary, so the file it names is read as
production by every gate that calls it:

- `check_vcs_seam_bypasses` reddens. A test may spawn git and mint a
  backend; production may not. `src/sync.rs`'s module moved to
  `src/sync/tests.rs` trips it — and the gate bails there, so the checks
  behind it go unmeasured.
- `src_code_identifiers` and `src_code_doc_filenames` widen *silently*,
  which is worse than reddening. They are the evidence and exemption sets
  `check_doc_symbol_refs` and `check_doc_citations` consult, and an
  identifier spelled only by that module's tests would begin counting as
  proof that a name a comment cites still exists. `src_code_identifiers`
  records that this exclusion held a live mutation.
- `check_env_input_reads` wants an allowlist entry for every `std::env`
  read the moved file carries.

`src/vcs/testing.rs` lives this way today and trips none of them, because it
is a fake `Vcs` that spawns nothing and mints nothing. It licenses a
hand-built double in its own file, not a fixture-heavy module.

A module that must move takes that scope with it: widen
`before_test_module` to follow the declaration into its file first, with its
own seeded failure, and measure what those checks report once they can see
it.

## Test binaries

`tests/` builds a handful of test binaries, one per directory: cargo makes
`tests/<area>/main.rs` a binary named `<area>`, and every test file is a
module of one of them, declared in that `main.rs`. A file keeps its name as
its module, so `tests/sync/sync_to_test.rs` is the module `sync_to_test` of
the `sync` binary and its tests are named `sync_to_test::<fn>`. The shared
helpers in `tests/common/` are one module tree every binary declares as
`common` (`#[path = "../common/mod.rs"] mod common;`), and a test file reaches
them with `use crate::common;`.

An area groups what is edited together, because a change to any file rebuilds
its whole binary: a binary per area keeps that rebuild to the area's files
rather than the suite's. `source` holds the structural pins, compile-fail and
seal probes and the tests of the test tooling; `docs` the doc-claim, explain,
prime, schema and refusal-entry tests; `process` plugins, `rwv each`, job
control and concurrent rwv processes; `vcs` the git seam and branch model;
`doctor` doctor, status and the health and state checks; `sync` sync, land,
abort, lock, push, pull, fetch and update; `weave` workweaves, branches,
members, clone, init, activation and project resolution; `integrations` the
ecosystem integrations, hooks and surfacing; `scenario` the scenario harness;
`kill_matrix` the matrix that kills every verb at every pause point it passes and
continues or aborts it, in a binary of its own because it runs as long as the rest
of the scenario binary and cargo runs test binaries in sequence, so the
binary's time adds to the stage's wall time; `tool_matrix` the
matrix that runs each ecosystem tool's mutating verbs for real in a weave and a
workweave and checks the surfacing invariants after, in a binary of its own
because its rows need every tool installed and the gate runs it only as a stage.
`test_pause_build` is a binary of its own because the gate's `no-test-pause`
stage builds it without the `test-pause` feature, and a binary of one file is
all that stage should compile.

A file no binary declares never runs, and nothing reddens for it.
`tests/source/test_binary_layout_test.rs` fails on any `.rs` file under
`tests/` outside `fixtures/` that no binary's module tree reaches, that two
binaries reach, or that sits directly under `tests/` (cargo would make it a
binary of its own); it holds its module walk equal to the dep-info rustc
writes for its own binary. A new test file goes in the area it is edited
with, and its `mod` line goes in that area's `main.rs`.

### Running part of the suite

The gate's test stages pass `--release --features test-pause`, and so should
any run whose result you compare with one; they are left out below. The gate
runs the suite under cargo-nextest, which `scripts/ci-local.sh` builds at the
release `.config/nextest.toml` pins; `cargo install cargo-nextest --locked
--version <that release>` gives the same one.

```sh
cargo nextest run --test sync                           # one area
cargo nextest run --test sync sync_to_test::            # one file's tests
cargo nextest run --test sync -E 'test(=sync_to_test::a_test)' # one test
cargo test --doc                                        # the doctests
```

A positional filter is a substring of the test's name, so `sync_to_test::`
also selects a file whose name ends in `sync_to_test`; `-E 'test(=<name>)'`
takes the whole name. nextest does not run doctests, so those go through
`cargo test --doc`.

### Test kinds

Every test nextest runs is of exactly one kind, and `.config/nextest.toml`
says which: one profile per kind, named `kind-<kind>`, whose `default-filter`
selects its tests.

- `unit`: the library, binary and example targets and the `source` binary,
  in-process tests and structural pins, but for the tests that take seconds
  and cannot be made cheaper. The pre-push hook runs this kind on
  every push, so a unit test is cheap; the ones that are not are named in
  both kinds' filters, beside the other slow library tests.
- `contract`: one verb against a fixture, the other area binaries (`docs`,
  `doctor`, `integrations`, `process`, `sync`, `test_pause_build`, `vcs`,
  `weave`) but for their `e2e_` modules, and the slow library and `source`
  tests `unit` leaves out, each named in both kinds' filters.
- `e2e`: a workflow of several verbs, or the docs' recipes run verbatim, the
  `scenario`, `kill_matrix` and `tool_matrix` binaries and every module whose
  name starts `e2e_`.

A kind selects by binary and by module prefix, and by a list of tests only
for those slow tests: a new file in an area binary takes the area's
kind, and a file that runs a workflow end to end takes the `e2e_` prefix. A
test that waits a fixed budget or bound is given a test-sized one through the
knob it reads before it is moved out of `unit`, where that leaves it seconds of
tolerance on a loaded host. `cargo nextest run --profile
kind-contract` runs one kind, and `scripts/test-kinds.sh --filter
unit,contract` prints the filterset of several, for `-E`. The full gate's
`test-kinds` stage runs `scripts/test-kinds.sh --check` over the suite's
build, ignored tests included, and fails on a test in no kind (a new binary
no filter names), a test in two, a kind that selects nothing, and a
`default-filter` the script reads otherwise than nextest does; it reads each
as one single-quoted line. The tiers select by binary and stage, not by kind.
Doctests run outside nextest and belong to no kind.

### Every test runs in a process of its own, and still owns nothing process-wide

nextest runs each test in a process of its own, a test of one binary beside a
test of another, all at once, `RUST_TEST_THREADS` of them (see the gate
section). A test still owns nothing process-wide: `scripts/docs-readers.sh`
and a plain `cargo test` run a binary's tests as threads of one process, and a
test that passes only when it runs alone is a test that fails on a busier host.
So a test owns not the environment, not the working directory, not a signal
handler or panic hook, not a fixed temp path or port. A test that needs any of
those starts a process — usually this binary again, playing a child role — and
passes what the child needs on its command line and environment. What a
process of its own changes is what a static holds: a `OnceLock` caching the
temp root, a listing check or a helper name is computed once per test instead
of once per binary and shared with nothing, and a thread-local's destructor may
never run: not on the process's main thread, and not on a thread the process
exits before, which `std::thread::scope` allows because it waits for its
closures and not their destructors. A test home is therefore also removed at
exit (`tests/common/test_home.rs`). The
statics in `tests/common/` are all of that kind, caches that a test rebuilds
for itself, and no test reads what another left in one; the suite passes with
every test alone in its process and with tests sharing one. Two rules come with
that:

- **A child is selected by a derived name.** `common::test_name(f)` takes the
  `#[test]` function itself and returns the name libtest selects it by,
  having checked the binary lists that test exactly once; its `selector()`
  is the argument list. A name typed as a string goes stale when the test
  moves, and an `--exact` that matches nothing exits 0 having run nothing.
  `common::rerun_one_test` also requires the child to report one test run.
- **A program a test runs is written by a child process.** Exec fails with
  `ETXTBSY` while any process holds the file open for writing, and every
  child another thread forks inherits the test process's write handles until
  it execs. A script, hook or stand-in tool goes on disk through
  `common::write_executable`, `write_program` or `copy_executable`, which
  write it from a child process, never through `std::fs::write` and a
  permission change.

## Behavioral pins and structural pins

A **behavioral pin** asserts an observable outcome through a supported
surface: the shipped binary, published wire bytes, a rendered message. A
**structural pin** asserts a property of the source itself: a scan, a
count, a call-site arity, a compile-fail probe.

Behavioral is the default. A structural pin is licensed in exactly two
situations, and the license is stated in the test's own doc comment:

- **No behavioral assertion can distinguish** correct from broken on any
  platform or fixture the suite reaches. The shipped precedent is a
  single-read chokepoint whose divergence window is too small to drive
  (`tests/source/source_classification_single_read_test.rs`).
- **The property is a prohibition over an enumerable population** — a seam
  census, a destructive-call inventory
  (`tests/source/destructive_ops_audit_test.rs`).

Expense is not a license: a behavioral drive that would merely be slow is
still the required form. Only impossibility on every reachable platform and
fixture licenses the structural stand-in.

Obligations that come with the license:

- **State your own scope.** The pin's doc comment names what it reads —
  which files, which patterns — and therefore what is invisible to it. A
  regression outside a structural pin's scope is caught by nothing, so the
  scope statement is the coverage boundary and must be readable, not
  inferred from the implementation.
- **Count uses, not mentions.** Doc comments, test literals, and prose
  inside string literals are not call sites. An instrument that counts the
  thing quoting a name rather than the thing using it both over-counts
  (prose trips it) and can be satisfied by prose (nothing real behind the
  count).
- **Derive the population; don't hand-enumerate it.** Where a closed set
  exists — a published schema, an exhaustive match, a trait's implementor
  list — derive the pin's population from it, so a new member reddens the
  pin instead of silently extending past it. A hand-written count is the
  weakest form: it misses new callers of an already-counted site, and its
  justification prose rots into a false enumeration.
- **Guard a walk with a second derivation and a witness, never a number.**
  A walk that has gone blind passes every assertion over what it found, so
  it needs a guard — but an exact count is edited to whatever the tree
  produced by every change that adds a member, and a floor is lowered by
  every change that removes one, and neither sees one member lost. Hold the
  walk equal to a second derivation of the same population (the schema
  schemars derives against the enum's declaration, a shape-blind scan
  against a shape-aware one, one direct run of a script against the runs a
  wrapper makes), and name one member the walk must contain. Where the walk
  has no second derivation, the named member is the guard.
- **A finding a structural pin records, it generates.** A census whose
  finding is a list — the refusal sites no test reads — is an artifact
  `cargo run --example generate-explain` writes and the gate's drift stage
  compares, not a fixture a test holds to a number. A change to the list
  shows in review as a diff, and a change that adds a member regenerates
  rather than hand-editing a table. The judgment a list cannot derive
  belongs at the site that owns it, in a form the scan reads: the class of
  an untokened error is `untokened!`'s first argument, not a column beside
  it.
- **Suppression scope equals naming scope.** If findings are reported
  per-file, exemptions are per-file too. A global exemption fed by a local
  mention widens the blind spot beyond the file that earned it.
- **Justification prose follows the same rule.** An allowlist entry whose
  justification names a type gate (a proof parameter, a sealed
  constructor) survives new callers; one that enumerates callers rots
  silently. Prefer the type-gate claim; where only a caller enumeration is
  available, assert the measured caller count so a new caller reddens the
  entry rather than the prose.

## Mutation evidence

A test enters the suite with recorded evidence that it reddens on the
defect it guards:

- **Bug fix:** revert the fix and run the new test. Revert *every* site the
  test asserts on — a partial revert can leave upstream code synthesizing
  the signal the old code read, and then the probe is the bug.
- **New mechanism or prohibition:** seed the violation and observe the red.
  If a script applies the seed, the script must assert its anchor matched —
  a patch that silently no-ops gates an unmutated tree and reads as
  evidence.
- **A compile failure is a void run, not a red.** A mutated tree that fails
  to build looks, at a glance, exactly like the red the mutation was meant
  to produce. A mutation is evidence only if the tree still compiles and a
  named assertion fired; record which.
- **Undo mutations by reversing the patch, never by checkout** — checkout
  restores the committed state and destroys uncommitted work.
- **A seeding script guards before it writes and proves its restore.** Before
  writing, check that the anchor matched exactly once and that the
  replacement is non-empty — an empty replacement leaves the reverse patch
  nothing to anchor on. After restoring, and after any interrupted run,
  compare the file to its pre-run bytes and require a clean
  `git status --porcelain`.
- **Check which assertion fired.** An older assertion may catch the
  mutation first, leaving the new pin unexercised behind a red that looks
  like proof.
- **Run each instrument on its own.** To learn which instruments catch a
  mutation, run one test file per invocation — its binary and its module,
  `cargo nextest run --release --features test-pause --test <area> <file>::` —
  and record a verdict for each. A whole-binary run reports a red for the
  binary, not for the instrument, and `cargo nextest run` without
  `--no-fail-fast` stops at the first failing test, leaving every later one
  unrun rather than green.

### Mutating a landing's diff

`scripts/mutants-on-diff.py --base <rev> [--rev <rev>]` writes a fault into
each source line the diff changed, one build per fault, and runs the unit
tests of the touched modules. It is run by hand on the machine that builds
fast before a change lands, not by CI or `scripts/ci-local.sh`. The cargo-mutants
release is `.config/mutants-version`, installed by `scripts/mutants-pinned.sh`
as nextest's is. The fault is in the source, never behind an environment
variable: many tests start rwv with a cleared environment, so a variable does
not arrive and the run would say that nothing catches the guard.

A missed mutant is reported as one of two results. *Never run*: no line of
its span ran under the chosen tests, so the test is missing or not chosen
(`--also` names more tests). *Ran, no test failed*: the line ran and every
test passed with the fault in. A survivor in code that refuses, keeps or
restores needs a test or a written reason before the change lands; elsewhere it
is a note. A build killed by signal 9 is no result and is run again.

cargo-mutants makes no fault of an `if` condition or of a closure's result,
only of operators, match guards, function results and struct fields; a guard
written as `if !xs.all(f) { return None }` is not tried and needs a test of
its own.

A mutation that stays green is a finding, not a pass. Green has exactly
three explanations, and the recorded evidence must say which:

1. **Not reached.** Requires a reachability control — a poison mutation at
   the same site that does redden, proving the site executes.
2. **Reached but indistinguishable here** — the platform or fixture
   collapses the two behaviors. State the collapsing condition; this is
   the situation that licenses a structural pin (above).
3. **Caught by another instrument.** Name it. If both instruments are kept
   as necessary, prove necessity with opposed mutations — one that only
   the first catches, one that only the second catches. "Both catch this
   one" proves overlap, not necessity.

Redundancy claims point the other way and carry the same burden: to show a
test redundant, remove it, apply the mutation it guarded, and show the
surviving instrument reddens — plus a control showing the removed test used
to. Green with both removed proves the coverage never existed, which is a
different finding.

Complementarity claims carry the same burden again: when two instruments
are described as complements ("variant width is that file's job;
byte-level minting is this one's"), the claim must name a defect each
alone would miss and show the other catches it. A claimed division of
labor can have a hole in the middle that each half's own stated remit
hides.

## Fixture discipline

- **For every input a fixture holds constant, ask whether production
  guarantees the constant.** If production does not, at least one test must
  diverge it. A property shared by every fixture is an assumption the suite
  cannot see past: an entire input plane can go uncovered behind one shared
  fixture default, and every bug in that plane arrives "tested".
- **A degenerate fixture blinds value assertions.** A fixture that
  collapses two representations into one — the same name for two roles, one
  integration where scope needs two, matching values where divergence is
  the subject — cannot tell them apart however exact its assertions look.
  Ask what the fixture collapses, not what the test asserts.
- **Build only shapes production writes.** A hand-built unsupported
  topology manufactures findings production cannot produce — and a fixture
  that builds one may itself be the defect the suite is encoding.
- **Port or skip, never quietly vacate.** When a precondition stops
  occurring, the test either ports to the new precondition or becomes a
  visible skip that names its lift condition. A skip that outlives its lift
  condition is the same defect one step later.
- **An existing test may encode the defect.** A red under your fix can be
  the old wrong behavior written down. Reread the failing assertion against
  the promise, not against the previous output.
- **A shared fixture serving several pins owes its own scope statement** —
  the inputs it holds constant and the members it never samples — and a
  compensating fixture elsewhere owes a back-pointer from the shared
  fixture. A silence stated only at the consuming site is invisible from
  the instrument.

## Low-signal marks

Any of these marks a test for scrutiny. None is an automatic deletion; each
is a question the test must survive:

- Asserts the fixture, not the subject — the assertion would pass against
  the fixture-construction code alone.
- Compares through a helper more tolerant than the production render — green
  whether or not production leaks. Assert through the render production
  uses.
- Substring match where agreement is the property — a pin meant to keep a
  header and its command in step cannot enforce agreement by containment.
- Necessary-but-insufficient assertions ([code-style.md](code-style.md)
  names this pattern for source review; it applies doubly to tests).
- A count standing in for an enumeration.
- One-outcome sampling on a multi-outcome surface — a conformance layer
  that drives only the success path validates nothing about failure bytes.

## Deletion, replacement, and what they carry

Deletion is a licensed outcome, not vandalism — this repo has done it on
principle: an invariant checked by construction should not also carry a
tripwire (the type split in [branch-model.md](branch-model.md)). Three
licenses:

- **By-construction supersession.** The invariant became unrepresentable —
  a parameter deleted, a type sealed, a compile error where the violation
  was. The tripwire that watched for it retires in the same change.
- **Fossil.** The test pins capacity that no longer exists. Measure first —
  does anything still vary the input it pins? — then delete. Alpha-level
  software exists so that fossils don't; a fossil kept-and-documented is
  still a fossil.
- **Proven redundancy.** Per the mutation section: surviving instrument
  named and shown to redden, control shown.

**Replacement** is its own move, distinct from deletion and from accretion:
when a design change swaps the invariant itself, the new pin lands in the
same change that retires the old one, with its own mutation evidence —
never a gap between them.

A deletion or replacement records, in the change that performs it: the
measured vacuity or the surviving coverage, and — only for
live-but-contested capacity — the trigger that would justify reversal.

## Asserting a refusal

`tests/common/cli.rs` holds `run`, `succeed` and `refused`. A test that
expects a refusal asserts it with `refused(&out, State::<Variant>)` for a
judged state or `refused(&out, RefusalKind::<Variant>)` for a token: exit 1,
the judged line or the token's route, and the route lines last. A failure
any other way — a panic, a usage error, a different state of the same axis —
does not satisfy it.

It is also what the refusal census reads. `docs/internals/refusal-census.tsv`
credits a site as read only by a test that names the site's own state or
token in a `refused` call (or a token in a route assertion), so a test that
checks a refusal by substring, or by its axis alone, leaves the site unread
there.

## Prohibitions get a red test

A rule of the form "X must not happen", and every deliberate silence ("the
tool does NOT do Y"), gets a test that fails when the rule is broken:
compile-fail probes, asserted non-findings, pinned known-limits. Prose
prohibitions decay when the next reader "fixes" the asymmetry; a red test
converts that drift into a conversation with the original decision.

## Instruments are subjects

Gates, scans, and summaries are tested like the code they guard:

- Feed a known red through any new summary or filter before trusting its
  green — field-separator quirks and pattern edge cases drop lines
  silently.
- Per-suite numbers require self-labeling output — invoke one suite at a
  time, or pair each result block with the header naming its suite.
  Positional reading of multi-unit output fabricates attributions.
- Prove the gate cannot print green on failure: a terminal "all passed"
  line is stage-relative; the evidence is the enumeration of stages run,
  not the sentence.
- A check that never fires may be blocked upstream — assert the enumeration
  reaches your predicate, not only that the predicate is correct.
- Judge a gate from its output, never from a piped exit code.

## The gate and its tiers

`scripts/ci-local.sh` with no argument is the full gate, and it is what CI
and the release gate run; the pre-push hook runs its quick kinds (below). Its stages run lint-first: `fmt`,
`clippy`, `jj-build`, `model-build`, `doc`, `drift`, the two cross-target checks,
`test-kinds`, then the suite stages, so a lint, drift or kind red is reported
before any suite pass. Gates on one host are not queued: each starts at once,
and the host shares itself out
by niceness. `RWV_GATE_NICE=<n>` (0 to 19) runs the whole run, every process a
stage starts included, at niceness `n` itself, not `n` steps above where it
started; unset, the run keeps the niceness it started with. A gate that should
yield to others on the host runs at 19, and one whose result others wait on
runs unset. A value below the niceness the gate starts at is refused, since
raising priority takes privilege. `RWV_GATE_SLOTS`, `RWV_GATE_LANE` and
`RWV_GATE_SLOT_DIR` set are refused, naming `RWV_GATE_NICE`.

`RWV_GATE_TMPFS=<size>` (`8G`, `4096m`) backs each suite stage's test temp root
with a private tmpfs of that size and 2097152 inodes, mounted in the stage's
own mount namespace, so the host's `/tmp`, its inode cap and other sessions are
untouched and the fixtures write RAM, not the disk. It is never chosen from
free memory. It needs gate isolation; where that is off or the tmpfs cannot be
mounted, one `NOTICE` line names why and the temp root is on disk. tmpfs has no
reflink, so a stage with the option never exercises reflink mode: every stage
prints `test temp root:` with the filesystem it ran on, and the full gate
without the option, or the release tier, is the run that covers reflink. Test
homes left behind fail a tmpfs stage as on disk. Named tiers split the
script:

- `scripts/ci-local.sh --tier=fixup --reuses=<sha>` runs `fmt`, `clippy`,
  `jj-build`, `model-build`, `doc` and `drift` and no suite, for a commit that changes
  only lint, formatting or comments (or is clippy's own `--fix` output) on a
  parent that passed a seat tier. The reuse of that parent's suite result is
  the caller's judgment; the line names the parent, and the full gate's
  whole-suite run is the backstop.
- `scripts/ci-local.sh --tier=docs --base=<rev>` runs `drift` and
  `test-docs`, for a change under `docs/` and nowhere else. It refuses before
  any stage, naming `--tier=seat`, when a path outside `docs/` differs between
  the merge base of `<rev>` and `HEAD` and the working tree, untracked files
  included; its line names that merge base. `test-docs` runs the `docs`
  binary whole and each module `tests/docs-readers.tsv` lists, by binary.
  `scripts/docs-readers.sh` writes that list: it builds the seat suite with
  every file under `docs/` empty and runs it with `docs/` an empty directory,
  both through bind mounts in a user and mount namespace, and lists the test
  modules with a test that fails there twice and passes with `docs/` in
  place. The `docs-readers` stage runs it with `--check` and fails on a list
  that no longer matches. A test that begins reading a page between two
  checks is missed by the docs tier and caught by the full gate.
- `scripts/ci-local.sh --tier=seat` runs `fmt`, `clippy`, `jj-build`,
  `model-build`, `doc`, `drift`, `no-test-pause` and `test-inner`, for a seat that reports
  before landing. `test-inner` is the suite without the binaries
  `TEST_INNER_EXCLUDED_BINARIES` names (`scenario`, `kill_matrix`,
  `tool_matrix`); a test pins that each name is a real binary and that the
  seat tier runs none of them. `model-build` checks and lints the model crate
  across all targets, its example binary included, which no test stage
  builds. A seat runs by itself any test file its change adds or names in an
  excluded binary. The full gate, the run with no argument, runs every default
  stage once and is what the batch tip and CI run.
- `scripts/ci-local.sh --tier=release` runs every default stage and the
  stages that otherwise run only when named: `e2e-content`, `kill-matrix`,
  `scenario-collisions`, `stop-crossing`, `tool-matrix`,
  `scale-matrix`, `git-floor`, `model-check`, `book`, `dist` and
  `docs-readers`.

The fixup, docs and seat tiers are subsets of the full gate, not shares of it. A
change touching `cfg(windows)` or macOS-only code, or how line endings are
read, written or compared, runs the full gate in its own checkout, since the
`windows`, `apple` and `test-ambient-autocrlf` stages a seat tier skips are
what catch it. A tier run's terminal line names the tier and its stages, so
its log never reads as a full gate's. `--tier` and `--stages` are refused
together.

`scripts/ci-local.sh --kinds=<kind>,...` runs the named kinds: `fmt`,
`clippy`, `jj-build`, `model-build`, `doc`, `drift`, `windows`, `apple`, `test-kinds`,
`unit`, `contract`, `e2e`, `e2e-content`, `doctest`, `stop-kinds`, `autocrlf`,
`no-test-pause`, `kill-matrix`, `scenario-collisions` and `stop-crossing`. `unit`, `contract` and `e2e` are the suite through the
`kind-<kind>` profiles of `.config/nextest.toml`; `autocrlf` is the
`test-ambient-autocrlf` stage; every other kind is the stage of its name. Each
kind runs as its own run of the script. A red among the cheap kinds holds
back `e2e`, `e2e-content`, `stop-kinds` and `autocrlf` named after it, each
reported `unrun-kind`; every other kind still runs. The run ends with one line per kind it was given: `passed-kind:
<kind>`, `failed-kind: <kind>`, or `unrun-kind: <kind> <reason>` where the
kind did not run or did not finish (a target not installed, no cargo-nextest,
a run cut off by its bound or a signal, a refused run, a name that is no
kind). It exits 0 only when every kind passed. `--kinds` is refused with
`--tier` or `--stages`.

`jj-build` is clippy, warnings denied, over every target of the build with the
feature `jj-engine`, as it would ship and then with `test-pause`; `clippy` and
the suite stages leave `src/jj` out. The `windows` stage lints the same build for
`x86_64-pc-windows-gnu`, beside its check of git's build for
`x86_64-pc-windows-msvc`: the jj build's dependencies compile C for the msvc
target, which takes a Windows host, and `ci-checks.yml`'s `windows-check` job is
that one. The kind `windows` is unrun where either target is missing, and red
where either build is.

`.githooks/pre-push` gates the tip of each pushed ref, once per distinct
commit, with `scripts/ci-local.sh --kinds=fmt,clippy,model-build,doc,drift,unit`.
The kinds it leaves out — `jj-build`, `windows`, `apple`, `test-kinds`, `contract`, `e2e`,
`doctest`, `stop-kinds`, `autocrlf` and `no-test-pause` — are GitHub's CI, which runs the
full gate on every pushed commit; the hook's closing line names both lists. It
gates the pushed commit, never the pushing tree, in a detached worktree outside
the clone, so no weave `[workspace]` manifest is above it: one kept worktree
per clone at `${XDG_CACHE_HOME:-$HOME/.cache}/rwv/pre-push/<key>`, which each
push checks out at the pushed commit and cleans of everything but `target/`,
and which builds incrementally (`CARGO_INCREMENTAL=1`, no compiler cache:
sccache refuses incremental builds). Its `target/` grows to several GB. A push
that finds the kept worktree held by another push, or cannot check it out,
gates in a throwaway worktree under `${TMPDIR:-/tmp}` instead, built from
nothing; the hold is a kernel lock on `<key>.lock`, so a killed push never
leaves it held, and a killed push's `index.lock` or half-added worktree is
cleared by the next. A version tag is refused unless GitHub's CI concluded
`success` on the tagged commit, whatever the hook ran.

Every run is bounded by `RWV_GATE_TIMEOUT_SECS`, default 10800 seconds. On
expiry the script stops its own process group, prints the stage that was
running and exits 124, a status no stage produces. It needs no `timeout`
binary. A test that moves itself into a group of its own is outside the cut.

Every stage that runs test code (`test-kinds`, `test`, `stop-kinds`, `test-ambient-autocrlf`,
`no-test-pause`, `test-inner`, `e2e-content`, `kill-matrix`, `scenario-collisions`, `stop-crossing`, `tool-matrix`, `scale-matrix`
and `git-floor`'s suite) runs it in a mount namespace where `$HOME` is
read-only except the workspace root `cargo metadata` names, its target
directory, `CARGO_HOME` and the stage's own temp dir. A test that writes the
operator's files, a global git config among them, fails with a read-only file
system instead of landing. The namespace is unprivileged: an outer user
namespace maps the user to root only to make the mounts, and the suite runs in
a nested one as the user's own uid with no capabilities, so a file's
permission bits bind it as they do outside, and what it creates is the user's.
The lint, doc and drift stages, the watcher, the compiler cache server and the
scripts that fill a cache under `$HOME` (`git-floor.sh`, `dist-pinned.sh`) run
outside it; a compile inside that finds no cache server runs the compiler
itself, since a server started there would keep the read-only view while
serving every seat. On every host, namespace or not, each of those commands
starts from an empty environment: the variables `STAGE_ENV_ALLOWED` in
`scripts/stage-env.sh` names, `CARGO_HOME` and `RUSTUP_HOME`, and a `HOME` made fresh inside
the stage's temp dir holding a fixed git identity (`rwv test
<test@rwv.invalid>`), with `XDG_CONFIG_HOME` beneath it. A git, XDG or
identity variable set where the gate was started does not reach the suite,
and an opt-in switch such as `RWV_E2E_INSTALL` does not either: opt-in tests
run outside the gate. One switch passes: `RWV_SCENARIO_MEMO_CHECK`, which
changes no outcome, only makes the scenario harness ask every store and
checkout again where it would answer from memory and fail where the two
answers differ. Where the namespace cannot be made (not Linux, no
`unshare` with `--map-user`, unprivileged user namespaces refused) the run
prints one `NOTICE: gate isolation is off` line naming why and runs the suite
without it.

`scripts/jj-suite.sh` sources the same `scripts/stage-env.sh`, so the suite on the
jj engine starts from the same cleared environment and fresh `HOME`; what it
sets for itself (`PATH`, `TMPDIR`, `CARGO_TARGET_DIR`) is in the allowlist and
passes. It ends by judging its log with `scripts/jj-judge.py`: a
failure `tests/known-failures.tsv` does not list for that engine and system is
red, and so is a listed one that passed. The head of that script says what else
is red and what a line of the list holds. `jj-suite.sh all` runs the parts cheapest
first, and once one is red it does not start `kill_matrix` and `scenario`, and names
them as not run; `--keep-going` runs every part whatever happens.

The part `scenario` crosses one stop of each kind as well, from
`tests/stop-kinds.tsv`, as the `stop-kinds` stage does on git's engine.

`ci-checks.yml`'s `jj` job runs that suite on Linux on every commit, in four parts
side by side, and counts as its other jobs do; a test holds that each test binary is
in one part. Of the kinds above, `jj-build` and `windows` lint the jj build, `fmt` and
`drift` read all source, and the job runs what `unit`, `contract`, `e2e` and
`stop-kinds` run. The others say nothing about the jj engine:

- `apple`: the macOS job's `jj-build` lints that build on a Mac.
- `model-build` and `no-test-pause` look at nothing the engines differ in, and
  `src/jj` has no doctest for `doctest`.
- `test-kinds`: a kind takes whole binaries, and the tests its filter names one by one
  are in both builds.
- `doc` leaves the jj build's rustdoc links unread.
- `autocrlf`, `e2e-content`, `kill-matrix`, `scenario-collisions` and `stop-crossing`
  run on git's engine alone.

On macOS the suite runs on the jj engine by hand, with `jj-suite.sh all`. On Windows it
is only compiled: `jj-suite.sh` does not run there.

A test that a `cfg` mark on the jj engine leaves out of one engine's build is not in that
engine's run, so the judge cannot name it; `tests/one-engine-tests.tsv` names each such test or
module of tests, the engine that has it, and what holds the same on the other engine: a test
that does (`holds`), in words why nothing has to (`none`), in words what should and does not
(`gap`), or that it only counts what one engine's work costs (`cost`). Several tests that show
one thing stand under one `promise:` line, which says that thing and answers once for them.
`tests/source/one_engine_tests_are_listed_test.rs` reads the marks and the list from source and
needs no build of either engine: it is red, naming file, line and the line to add, for a mark
with no line, a line with no mark, a promise with no test, a counterpart that does not exist or
that the engine it stands for leaves out as well, and a mark it cannot read.

A test that waits for a step only the git engine has, or counts the git rwv starts, fails on jj
and says nothing about it. The judge tells such a failure from any other and is red for it under
a head of its own: the test gets a mark and a place in that list.

`scripts/ci-local.sh --test-shard=K/N` runs the K-th of N shares of the suite in
every stage that runs it (`test`, `test-ambient-autocrlf`, `git-floor`), for a
host too slow to run the whole suite inside the bound; CI's macOS job runs it
as shards, the count set in `ci-checks.yml`. A share is nextest's
`--partition hash:K/N`: every test of every binary is in exactly one share,
hashed by its binary and name, so a new binary or test is in some share without
anyone editing a list and the scenario binary (by far the largest) is split
across shares. nextest does not run doctests; they are run by the first share.
With no `--tier` or `--stages`, shard 1 of N also runs every stage that is not
the suite and the others run only the suite stages; an explicit `--tier` or
`--stages` names what runs in every share. `windows-tests.yml` partitions the
scenario binary into three jobs the same way, with `cargo nextest run --partition hash:K/3`. `kill-matrix` is one test and
is not split. `tests/source/ci_local_stages_test.rs` holds that every suite
stage takes the partition, that the doctests run in exactly one share, and that
a malformed shard is refused before any stage runs.

The kill matrix is not in the full gate. `scripts/ci-local.sh
--stages=kill-matrix` runs its cells (about a quarter of an hour) and sets
`RWV_KILL_MATRIX=run`, without which the test that runs them returns at once
and prints the stage that runs it. Run it before a release and when a change
touches an operation's steps, pause points or abort.

Nor is the content check. `scripts/ci-local.sh --stages=e2e-content` runs
the e2e kind with `RWV_SCENARIO_CONTENT` set: every scenario step rwv runs is
also held to keeping what a checkout holds uncommitted, and each checkout
gets an untracked canary. It roughly doubles the scenario binary's time,
which is why it is off by default; a scenario that fails with it on names the
switch and the command that repeats that one test.

Nor is the collision run. `scripts/ci-local.sh --stages=scenario-collisions`
runs the scenario binary with `RWV_SCENARIO_COLLISIONS` set: each scenario
runs once undisturbed, recording the paths each step of rwv's adds to a
checkout, and again with an untracked file of other content put at each of
those paths before the step, which must keep it or refuse over it. It doubles
the scenario binary's time. The check it feeds, its canaries and what it cannot
see are stated in `tests/common/scenario_content.rs`.

Nor is the tool matrix. `scripts/ci-local.sh --stages=tool-matrix` runs the rows
of `tests/tool_matrix` and sets `RWV_TOOL_MATRIX=run`, without which each row
returns at once and prints the stage that runs it. With it set a missing tool
fails the row, so the stage needs a host with cargo, go, uv, npm, node and pnpm.
The rows work offline: every dependency is a path or workspace dependency
between the two members of the fixture weave, and every cache is in its temp
root. A row prints one `MEASURED` line to stderr per surfaced name, saying
whether the tool's write left the link or a real file. The checker the rows share
is `tests/common/surfacing_invariants.rs`; `surfacing_checker_test.rs` shows each
of its checks firing on a root built to break it, and runs in the `test` stage.
Run the stage before a release and when a change touches surfacing, an
integration's declared files, or how a tool's write is taken into the project.

Nor is the git floor. `scripts/ci-local.sh --stages=git-floor` runs the suite
against the oldest git release rwv runs on, built on first use into a cache
outside the repository ([git-floor.md](git-floor.md)); CI runs it as its own
job.

Nor is the formal model. `scripts/ci-local.sh --stages=model-check` builds
`model/`, then runs its tests and its release set inside a systemd scope capped
at 8G of memory with no swap, and refuses where `systemd-run` is absent
([formal-model.md](formal-model.md)). Run it before a release and when a
change touches an operation's step table, pause points or recovery.
`tests/source/model_link_test.rs`, in the `test` stage, holds the model's
step tables to the pause points the code passes.

Nor is the scale matrix. `scripts/ci-local.sh --stages=scale-matrix` builds the
release binary and runs `scripts/scale-matrix.py`, which builds a weave of two
projects of thirty members each, three workweaves per project, over local bare
remotes (HOME redirected, reflinked copies of one prepared state per verb),
changes exactly one member in the seat, and runs the verbs an agent fleet runs.
Every run is under `GIT_TRACE2_EVENT`; the stage counts git processes by the
checkout they ran in (the changed member, the unchanged members of the seat and
the primary, sibling seats, other projects), top-level network commands
(`fetch`, `ls-remote`, `push`, `clone`, `pull`) in unchanged members, and the
refs, reflog lines, objects and files (index rewrites separately) written in
unchanged members, from before and after snapshots of every store and the files
newer than a marker taken before the run. It asserts counts only: a local verb
contacts no remote; a verb whose contract writes nothing in a member writes no
ref, reflog line, object or file there; a verb that reads members starts at most
`PROCS_PER_UNCHANGED_MEMBER` git processes per unchanged member and a verb that
reads none starts none; a verb scoped to one seat or project starts none in a
sibling seat or another project. Wall time is printed per verb and never
asserted, so a loaded host cannot redden the stage. A count above its target
must be listed in `EXCEPTIONS`, a table of verb, metric and the most that
count may be today; the stage prints the table, fails when a count passes its
listed ceiling, and fails when a listed count is back within its target, so a
fix that lands removes its entry. `--baseline` prints every count above its
target as an `EXCEPTIONS` line, for writing a new entry or re-baselining after
a fix; `--list` prints the verbs, `--verbs a,b` runs a subset.

Growing members does not grow what else a weave holds, so the stage then runs a
growth pass: one project of three members, built twice, once small and once
grown in workweaves (each with a lock of its own), the changed member's local
branches, its restore points and the relocks in the project's history, with the
seat's member ahead of its target and behind it. `sync`, a `sync` that stops on
a conflict, `land`, `land --retire` and `status` run in each, and the git processes each
starts in the grown weave must total the same as in the small one, or exceed it
by no more than its `GROWTH_EXCEPTIONS` entry allows; an entry whose verb no
longer grows fails, as an `EXCEPTIONS` entry does. Wall time is printed for
both and never asserted. `--growth off` skips the pass and `--growth only` runs
nothing else. The stage needs
python3, GNU `cp` (for `--reflink=auto`) and a real filesystem in `TMPDIR`,
and takes a few minutes, most of it building the fixture.

Nor is the book. `scripts/ci-local.sh --stages=book` runs the tests of
`scripts/build-book.sh`, which the test stages leave ignored because they need
the pinned mdbook pair (`scripts/build-book.sh --install`): the published book
builds with nothing logged above INFO, and a book whose build logs an error
fails. A missing tool fails the stage; CI's book job runs it.

`--tier=release` is every default stage, then `e2e-content`, `kill-matrix`,
`scenario-collisions`, `stop-crossing`, `tool-matrix`, `scale-matrix`,
`git-floor`, `model-check`, `book`, `dist` and `docs-readers`, the gate to run before a release. The `dist`
stage runs `dist generate --mode=ci --check` with the cargo-dist release
`dist-workspace.toml` pins, which `scripts/dist-pinned.sh` fetches into a cache
outside the repository; a `release.yml` that differs from what dist generates
fails it, and `dist generate` is the fix. CI's `dist` job runs it. The source test that `POINTS` matches
the source, and the test that every point a shape passes has a cell or a
`same_as` entry, stay in the `test` stage.

Every stage that runs the suite runs it under cargo-nextest and sets
`NEXTEST_TEST_THREADS` from `RUST_TEST_THREADS`: half the host's cores, never
fewer than four (or every core, on a smaller host), unless the caller set
`RUST_TEST_THREADS`. nextest runs that many tests at once across all binaries,
each in a process of its own, and the same value is exported to the tests
themselves (the kill matrix sizes its own pool from it). At one process per core
several gates at once oversubscribe the host while one gate alone runs no faster.

The release of nextest is `nextest-version` in `.config/nextest.toml`.
`scripts/nextest-pinned.sh` prints the directory to put first on `PATH` for
that release: nothing where the `cargo-nextest` on `PATH` already is that
release, else a build with `cargo install --locked --version` into
`$RWV_NEXTEST_CACHE` (default `~/.cache/rwv/nextest/<release>`), outside the
repository and outside the stages' mount namespace. nextest reads
`.config/nextest.toml` from the workspace root, which inside a weave is the
weave root and not this repository, so the gate passes `--config-file
.config/nextest.toml` (a run without it takes nextest's defaults, which list
every passing test). The profile runs every test to the end, reports a test over 60
seconds as SLOW, ends one that runs for twenty minutes and fails it, and gives the
kill matrix's binary an hour; `RWV_GATE_TIMEOUT_SECS` bounds the whole run. nextest puts each test in a process group of its own, which the timeout's
group signal does not reach, so on Linux each suite stage also runs in a pid
namespace (`unshare --pid --fork --kill-child --mount-proc`, made beside the
mount namespace): when the stage's process ends, the kernel kills everything in
the namespace, a test child that ignores SIGTERM included. Where a pid namespace
cannot be made the run prints one `NOTICE: gate containment is off` line; a log
with it is a run whose bound reaches only what nextest stops itself. Elsewhere
the gate has no mount namespace either. `tests/source/ci_local_stages_test.rs`
holds that a leaked child that ignores SIGTERM does not outlive the bound.
nextest runs no doctests: the `test` stage follows its run with
`cargo test --doc`, and `test-ambient-autocrlf` and `git-floor` leave them to
it. `no-test-pause` passes `--run-ignored all`, which is what `--include-ignored`
was; `book` and `model-check` still run their own tests under `cargo test`.

## The scenario harness

`tests/scenario/scenario_harness_test.rs` runs branching scenarios step by step in a
hermetic sandbox and holds every step to a set of invariants. A scenario is
data: a [`Seed`](../../tests/common/scenario_sandbox.rs) saying what the
sandbox holds beyond its fixed shape, and a list of steps, each carrying its
expected outcome and what it may do that an invariant would otherwise report.
Three modules carry it, and each has one job:

- **`tests/common/scenario_sandbox.rs`** builds the world: bare remotes,
  the machines that clone them, and the forge's own clone of each origin. Every
  git and rwv it runs sees a `HOME` inside the sandbox. A seed can add, per
  member, a fork remote and two mirrors of the origin (one keeping branches the
  origin drops, one pruning to an exact copy), give a member a role other than
  `owned`, and install an `update` hook on any remote that refuses the records
  branch. Any remote can be made unreachable mid-scenario by moving its bare
  directory aside behind a drop guard, so a scenario that fails during an
  outage still leaves the remote where its URL points. The key a member entry
  declares its branch under and the `.gitattributes` line for the lock are one
  constant each, which the seed and every hand edit of an entry spell from.
- **`tests/common/scenario_runner.rs`** performs steps and checks their
  outcomes. A forge event that a push can express (a force-push, a branch
  rename, a rebase-merge) is a sequence of plain `Action::Git` steps in the
  forge's clone; one no push can express (moving a remote's default branch,
  syncing a mirror) runs in the bare remote itself. A step may also commit by
  hand with git's plumbing, which is how a fixture lands a records entry or a
  lock on a branch nothing has checked out.
- **`tests/common/scenario_invariants.rs`** snapshots the sandbox before
  and after each step and compares the two. Its module comment is the one
  statement of what each check holds, what it reads, and what it cannot see;
  keep it that way rather than restating checks elsewhere.

The three modules, with the step builders both binaries share
(`tests/common/scenario_steps.rs`), live under `tests/common/` because
the `scenario` and `kill_matrix` binaries both run them.

### Every stop crossed

`tests/common/scenario_stops.rs` takes each stop a scenario reaches, a place
whose operation record stands after a step, and tries what a person may do
there (`git reset --hard`, each of `git rebase --skip`, `--abort`, `--quit` and
`--continue`, `git merge --abort`, a commit by hand, a checkout of another
branch, a detached look at another commit, the checkout's directory deleted, one
side taken with nothing staged, the replay finished with git, a file staged as
one text and saved as another, an untracked file where the way on writes one, or
nothing), then `--continue` or `rwv abort`, holding every invariant after
each. The sandbox is copied aside at the stop and put back after every trial,
so the scenario goes on from the stop as it stood. The module comment states
how a stop's kind is told apart, what a way on is allowed, and what it does not
try. The runner calls it after every step of the `scenario` binary, and it acts
only where `RWV_STOP_CROSSING` asks:

- `run`: every scenario crosses each kind of stop it reaches, at its first
  stop of that kind. The `stop-crossing` stage runs it, only when named or by
  the release tier, with `RWV_STOP_CENSUS` set, under which each scenario
  records the kinds it reaches.
- `chosen`: only the stops `tests/stop-kinds.tsv` names, one per kind, the
  first test and scenario by name that reach it. The `stop-kinds` stage, a
  default one, runs those tests alone. `scripts/stop-kinds.sh` writes the
  file from a census. The `stop-crossing` stage writes it from the census of
  its own run and fails where it then differs from the committed one, as the
  drift stage does, so a scenario that reaches a new kind fails the release
  tier until the file it left is committed.

A crossing, or a content loss the content check finds, that fails for a fault
filed of its own is a line of `tests/known-failures.tsv` beside those the suite's
judge reads, in the same columns: `stops` or `content` and a key where a test's
line has its binary and name, engine, system, when it fails, and the cause, which
here begins with the tracker id of the fault. An `always` line whose test passes fails the run, so the line goes with
the fix; a line for another engine or system than the run's is ignored. The
`stops` keys are read by `tests/common/scenario_stops.rs`, the `content` keys by
`tests/common/scenario_content.rs`, and `tests/common/known_failures.rs` holds
the format.

### The kill matrix

`tests/kill_matrix/kill_matrix_test.rs` kills each verb that records an
operation at every pause point the source declares that it passes, then runs
the verb's `--continue` in one sandbox and `rwv abort` in another. `POINTS` is
the one enumeration of pause points: a row per point, naming the cells that
reach it and, in `same_as`, the shapes that also pass it before what sets them
apart is live (a record being written, a scratch taken); a shape that stops,
drifts, retires or aborts differently gets a cell at every point after that.
A source test fails when the source declares a point no row holds and when a
row names a point the source no longer declares; another runs every shape once
per phase with the points each rwv passes traced to a file
(`RWV_TEST_PAUSE_TRACE`) and fails when a shape passes a point with neither a
cell nor a `same_as` entry, or a cell is named for a point the shape does not
pass. A shape is a verb in one setup (history, a stop, a carried dependent, an
in-place or as-refs landing); the cells are generated from the rows, and one
test runs every cell of every shape from one pool, as many at once as the gate
runs tests (`RUST_TEST_THREADS`), the unkilled runs a continue is compared with
first and then the cells with the most steps, so the stage ends on its
shortest cells rather than on its longest shape. `KILL_MATRIX_ONLY=<text>`
keeps the cells whose name (shape, point, phase and ending, as a failure
names them) holds the text. Where the host makes an unprivileged user and
mount namespace (`unshare --map-current-user --mount`, probed once per run),
each shape's setup is built once, its invariant checks included, and each cell
runs in a process of its own in a namespace where a copy of that fixture
(`cp --reflink=auto`) is bound at the path it was built at, so the absolute
paths the fixture holds stay true and cells of one shape stay apart. Elsewhere,
or with `RWV_KILL_MATRIX_FIXTURES=per-cell`, every cell builds its own fixture.
The run prints which (`kill matrix fixtures: shared` or `per-cell`). A cell passes when `--continue` ends in the state an unkilled run
ends in and when abort, typed in the seat and, for a landing, in its target,
puts every place back where `Step::capture` saw it. The end state compares
each place's branch tips (by commit subject and depth, since ids differ
between sandboxes), each branch's tree listing (without `rwv.lock` and
`rwv.toml`, whose text carries the sandbox path), the backups under
`refs/rwv/backup` (a tip-named backup as `<tip>`), status, and the manifest and
lock text. Abort leaves the backups as captured but for the slots it keeps,
named per shape. Each shape also has one cell holding its operation (stopped
where it stops, else killed at the point its abort-phase cells start from) in
which `rwv doctor --fix` runs in the primary of its weave and in a detached
seat there the operation does not touch before the abort, which must end as
the plain abort does: a repair run elsewhere in the weave leaves an operation
what its abort restores from. `DOCTOR_ELSEWHERE_CANNOT_FAIL` names the shapes
whose cell cannot tell the two apart, each with the measurement that says why. Steps run with no standing allowance: the killed verb, its
continue and its abort are given only the pins they rewind and the declared
branches they restore or rewrite, per shape. A point a verb passes before it
has written its record has a rerun in place of a continue. A point it passes
once its record is gone (`aligning-source`) has neither: the cell checks that
`rwv status` shows a member the verb left without a checkout as missing and
that `rwv doctor --all` names `rwv doctor --fix`, then compares the end state;
a pull, which aligns its workspace as `rwv update` does, leaves that alignment
to `rwv update`, which the cell runs before it compares.
A shape's `interrupted_at` names a point its `start` is killed at before its
`resume` recovers it; the points that recovery passes and an uninterrupted
start does not get `Recovered` cells, which kill the recovery there and end in
a continue or an abort, and the point list is found by tracing the recovery,
as it is for every other phase. A shape of kind `Repair` is a verb that
records no operation (`rwv doctor --fix --merge-edited-drift <checkout>`): its `start` is
also its `resume`, it has only a start phase, and its cell kills it at the
point, runs it again, and holds the end state to an unkilled run's, with `rwv
status` and `rwv doctor --all` reporting no operation in progress and no
error. Adding a shape of either kind is a `Shape` literal and the cells it
names in `POINTS` rows.
Two ends are by decision, the single-repo parity of a kill in a verb's last
instant: a landing with `--retire` killed at `ending` or `records-write` leaves
savepoints that `rwv doctor` reports as `orphaned-starting-state` and `rwv doctor
--fix` clears, keeping the seat's pre-rebase tips as backups; and one killed at
`records-write` also leaves the record of the branch it deleted, which the next
run of the deletion rule drops. Every cell passes on the tree.

### Scenarios

`docs/scenarios/*.md` pair an operator's intent with a transcript of what rwv
does today and a target, and `tests/docs/scenarios_test.rs` holds each Today
section to the binary: the test drives the commands in a hermetic fixture
through `tests/common/scenario_doc.rs`, which records each command, its output
and any non-zero exit, normalizes sandbox paths, commit ids, scratch names, the file-placement counts the filesystem decides, and
durations, and fails when the recording differs from the section.
One scenario also runs with `RWV_TEST_WITHHOLD=reflink,hard-link`, as on a
filesystem that clones and links no file, and holds the same section.
`RWV_BLESS_SCENARIOS=1` rewrites the section from the recording, to be
reviewed as a diff. A scenario is the instrument for a change of words or
behavior in a verb it drives, so its failure is a prompt to read the diff, not
to bless it. The corpus is outside the published book; its README says how a
gap's Target moves into a how-to when it ships.

### One test per case

nextest runs tests side by side, and a test that loops over independent
scenarios is one chain on one process: its time is the sum of its cases, and a
red does not name the case. A scenario run over several inputs goes through
`cases!` in `tests/scenario/scenario_harness_test.rs`, which makes one test per
named case from one body. The six chains that dominated the binary's tail
(each of them over a minute on a busy host, the longest over three) went that
way, the way `e2e_front_door_recipes_test` already runs each page's recipe as its
own test. Where nextest reports a test SLOW and its body has a `for` over
independent runs, split it the same way.

### What a step declares

A step's `Allowance` is the scenario's statement of what it expects the step
to do, read only by the invariants:

- `may_rewind`, `may_strand`, `may_rewrite`, `may_restore` and
  `may_leave_unresolved` name the repos in which the step may move a pin
  backwards, leave a commit no ref reaches, move a declared branch to or with
  its upstream, put a declared branch back to a commit its tip contains (as
  `rwv abort` restores what its operation moved), or leave a pin at a commit
  no ref of its backing repository reaches (a lock published ahead of its
  member, or a clone of one). Each is the seam for an operation the step
  names, never a blanket pass: a check that is spared still runs for every
  repo the step does not name.
- Its outcome is an `Exit`. `Exit::Succeeds`; `Exit::Refuses`, rwv's
  refusal, which holds only for status 1, the `<repo>: <axis> <state>` line
  of the state named (or, for a refusal that names a condition rather than
  a repo state, its kind), and that axis's or kind's route among the
  `rwv explain` lines that end the output; `Exit::Code`, an exact status,
  for anything else whose status is the thing under test (rwv's status 1 is
  never one: it is a refusal and names what refused); and
  `Exit::Undecided`, a step whose
  outcome the design has not decided yet. Only an exit expectation decides
  a step: claims alone do not. `assert_green` announces each undecided step
  it ran through as a skip; `assert_fully_decided_green` refuses one.
  `every_refusal_step_names_its_state_and_every_claim_has_an_exit` walks
  every constructor in `scenarios.rs`, a population read from the file
  itself, and fails on an rwv step expecting status 1 as a code and on a
  step with claims and no exit; a new constructor goes in that test's list,
  which `every_scenario_constructor_is_walked`, a unit test in
  `tests/source/` reading both files as text, holds to the file.
- Its claims are facts about the state afterward: marks reachable from a
  ref, or not (`Lacks`), on a remote it names (`RemoteContains`, any remote, a fork or a
  mirror included), a pin containing a mark, a workweave gone, a line
  judging a repo in a state (`Judged`), the step's output holding a text,
  or one of its lines being exactly a text (`OutputLine`, for a listing,
  where a substring would match its neighbors), a checkout on a branch, a
  branch's upstream on a remote (`UpstreamOn`), the project a weave root
  presents (`Presents`), a machine's entry on the records branch
  (`RecordIs`), and `LocalStateUnchanged`, which compares every checkout at
  a place — HEAD, branches, uncommitted changes and the project's lock —
  before and after the step.
- Its remote writes say which refs of which remotes the step may change, and
  how: a push creates a branch or moves it forward, an overwrite may move it
  anywhere, a delete removes it, and the forge's sync of a mirror may change
  any of its refs. A forge step declares its own; every other step that writes
  a remote must say so, or the write is reported.

### Adding an instrument

One instrument is one `Violation` variant, its `Invariant`, and one function
that `check` calls, all in `invariants.rs`, plus a paragraph in that module's
comment. Whatever it needs to read goes into `Snapshot`, so every check reads
the same state. It lands with a seeded-failure test in
`tests/scenario/scenario_harness_test.rs` that drives the violation through real steps
and asserts on the violation itself, not only on a red report; where the
instrument derives the set of refs it watches, add a test showing it watches
nothing it should not.

### Holding rwv at a pause point

A race inside one verb cannot be driven by whole-process steps. For those,
`src/test_pause.rs` provides named points: `test_pause::point(name)` compiles
to nothing unless the crate is built with the `test-pause` cargo feature, and
waits only when `RWV_TEST_PAUSE` is `<point>@<dir>` naming that point. The
first pass writes `<dir>/paused` and waits until `<dir>/release` exists or
its driver is gone; a value of any other shape stops the process. The driver
holds a lock on `<dir>/driver` for as long as it holds the process, and the
operating system lets go of a lock when its holder ends, however it ends, on
every platform: a held process that finds the lock free, or the file gone,
with no release written stops where it stands and acts on nothing. That is
what keeps a test killed outright, by a signal or a canceled run, from
leaving a process waiting behind it. A point sits immediately before a
compare-and-swap, so what the test changes while the process waits is what
the compare then reads. `RWV_TEST_PAUSE_TRACE=<file>` appends the name of every
point a process passes to `<file>`, which is how a test learns what a verb
reaches without holding it. `RWV_TEST_GIT_TRACE=<file>` appends the program, the
directory and the arguments of every git the process starts, one start per line, which is how a
test counts them, and says where they ran and which git ran, without a clock. Every rwv given the same file appends to it, and
an rwv that git runs, such as the lock merge driver, inherits the variable. The trace is an
instrument; only `workweave create` is held to a count, by the test named below. The harness is
`tests/common/spawn_count.rs`: `started_by` runs one command with its git traced
and returns what it started, `project_with_two_workweaves` is the fixture the
reports were taken on, and `table` renders a set of commands. Checked tests in
`tests/scenario/git_spawns_test.rs` hold the instrument itself: the trace
records what rwv starts, a second rwv appends to it, a command measured twice in
one state starts the same git, and one that starts none counts zero.
`creating_a_seat_starts_a_fixed_number_of_git_per_member_and_none_in_a_sibling_seat`
holds a create to at most so many git in each parent member and each new member,
and to none in any sibling seat; the numbers are the ones the create's remaining
reads need, and a read added per member or per sibling reddens it.
`git_spawns_test::git_started_per_command`, ignored by default, prints the count
and a tally by arguments for each of the fixed set of commands in a project of
three members and two workweaves; run it with `--ignored --nocapture` to
re-measure after a change.

The driving side is `tests/common/pause.rs`, and in the harness it is a pair
of steps: one spawns rwv armed at a point and ends once it is held, and one
releases it and takes its exit as the step's outcome. Between them the held
process is blocked, so every step's invariants read a state nothing is
changing. Every rwv a test spawns has the arming variable removed, so only
that step arms one.

The feature reaches the binary because the `rwv` an integration test spawns
is the one cargo builds for that test invocation:
`scripts/ci-local.sh` passes `--features test-pause` to both test stages, and
CI and the pre-push hook run that script. Two cargo invocations with
different features in one target directory relink the same
`target/<profile>/rwv` under each other, so run one at a time. A test that
holds rwv is written through the `holding_rwv!` macro, which compiles its body
in every build, reads the feature with `cfg!`, and announces a skip in a
build without it.

`debug_assertions` would not do: the gate runs the suite in release. That a
build without the feature carries no pause is held by
`tests/test_pause_build/test_pause_build_test.rs`: the gate's `no-test-pause` stage builds it
with no feature flags, as releases build, and asserts the spawned binary
holds no `RWV_TEST_` bytes, the prefix of every variable the feature reads,
whatever the feature defaults are. In the test stages the same file asserts
the binary does hold them, so the scan is shown able to see them.

### No verdict depends on elapsed time

A test's verdict never depends on how long something took. A wait ends on an
event: the file or state it waits for appearing, the process it waits on
exiting, or its driver going away. Polling for the event at a fixed interval
is how a test observes it, not a clock; a deadline whose passing fails the
test is a clock, however generous, because a loaded host reaches it on a run
that would have passed. Neither side of a pause has one: the driver waits for
`paused` or the process's exit, and for its exit once released; the held
process waits for a release or its driver's end. A sleep that waits for
something to have happened, and then asserts it, is the same clock spelled
differently; wait for the thing instead, or for a trace point
(`RWV_TEST_PAUSE_TRACE`) that says it has happened.

The backstop against a test that hangs is the gate's own bound, never a
per-step one: `scripts/ci-local.sh` bounds the whole run at
`RWV_GATE_TIMEOUT_SECS` seconds (default 10800, three hours: four times the
release tier's warm run, so a cold build on a slow host fits with wide margin),
and when it passes signals the process group it started for the run, names the
stage that was running and exits 124. CI and the pre-push hook run that script,
so the bound is the same everywhere; the CI jobs' `timeout-minutes` sits above
it as the outer net. A hang is a red the run reports when it is cut off, and a
test whose defect shows as a hang (a wait on an event that never comes) is a
correct test. A wait that is the behavior under
test, a verb's own claim budget or `rwv each --timeout`, may be measured, and
only from below: that the verb waited at least its budget holds on any host,
while that it finished within some bound does not.
