# The agent lens

> Project-first, session-last.

This lens is for harnesses, automation, and LLM-driven agents that need to drive a multi-repo workspace without the ambient session state a human relies on. It's also for the operator who wants to *delegate* work to an agent and bring the result back home cleanly.

Pick it up if you've ever had to explain your repository topology to an LLM every time you started a new session, or watched an agent accidentally refactor a third-party dependency it had no business touching.

## Humans use sessions; agents use missions

The [workspace lens](./workspace.md) describes how a human activates a project to make their *entire terminal* feel like the project — `cd ~/work`, then `cargo test --workspace`, then any tool sees a coherent workspace. Activation is a session-level operation.

Agents don't want sessions. They want a *path* — a workspace directory where the project is already coherent, where `rwv prime` reports who's who, and where the role annotations tell them what they're allowed to mutate. Agent interactions are project-anchored rather than session-anchored: they take a path and a task, and they don't depend on ambient shell state.

This is why most of the agent surface in `rwv` is *reflection over the project* rather than *commands that mutate session state*.

## The agent surface

This lens describes the recommended workflow pattern; the parts that are tool behavior rather than pattern are these:

### Discovery — `rwv prime`, `rwv setup`

`rwv prime` emits a structured "this is a repoweave workspace and here is what you can do" advert: active project, project repos, roles, and the key commands for the weave or workweave it runs in. Agent harnesses pick this up at session start as a high-signal map of the workspace that fits in an LLM's context window.

```bash
rwv prime                          # emit the advert
rwv prime --no-suppress            # always emit (default suppresses outside a weave)
rwv setup claude                   # register Claude Code context and workweave hooks
```

`rwv setup claude` registers four hooks in `~/.claude/settings.json`: `SessionStart` and `PreCompact` run `rwv prime` so workspace context stays in the prompt across compaction, and `WorktreeCreate` and `WorktreeRemove` delegate `claude --worktree <name>` to `rwv workweave create` and `delete` so every isolated Claude session gets a full multi-repo workweave instead of a single-repo worktree.

### JIT reflection — `rwv explain`

Agent harnesses should *not* scrape `rwv --help`. The reflection endpoint is `rwv explain`:

```bash
rwv explain                        # list every explainable verb
rwv explain <verb>                 # markdown bundle for that verb
rwv explain --schema <verb>        # the same bundle with its JSON Schema printed in full
```

The bundle has a fixed shape: *Purpose*, *Invocation* (flags, types, defaults), *Output* (a prose description plus, for `--json`-capable verbs, the URL of the JSON Schema; `rwv explain --schema <verb>` prints the schema as a fenced code block in its place), *Exit codes*, *Examples*, *Common errors*. An agent that wants to know "does `rwv push` support `--overwrite`?" parses the *Invocation* section of `rwv explain push`, not its training data.

The rendered bundles are committed at `docs/reference/explain/` for offline browsing — those files are build artifacts of `cargo run --example generate-explain`, not hand-authored. CI fails if they diverge from the templates.

### Structured output — the `--json` envelope

Every JSON-capable verb emits a self-describing envelope:

```json
{ "$schema": "<url>", "<key>": [...] }
```

The key is verb-specific (`repos` for status, `violations` for doctor, `outcomes` for sync). Schemas live at `docs/reference/schemas/<verb>.json` and are named by URL in the corresponding `rwv explain <verb>` bundle. Agents resolve `$schema` once and cache the schema; they don't assume any shape.

`-j` never changes the shape: under `rwv sync -j N` the envelope is the same as under `-j 1`, its records sorted by repo path, so one parser serves every worker count.

### Roles as a safety boundary

For an agent, the role on each repo is the difference between a successful refactor and an accidental upstream mutation:

- `owned` — the work surface; agent may edit.
- `fork` — agent may edit, but knows changes ideally flow upstream.
- `dependency` — agent should read but not edit (excluded from `rwv push` by default).
- `reference` — physically read-only on disk (tracked files have write bits removed) and excluded from ecosystem build files.

The role is machine-readable in `rwv.toml` and surfaces in `rwv status --json` so the harness can use it directly as an allow-list. See [workspace lens — Roles](./workspace.md#roles-change-resistance-made-explicit) and [reference/roles](../../reference/roles.md).

## The recommended pattern: agent workweave as gravity well

The standard workflow for agent delegation is to give the agent its own workweave. *This is a recommended pattern, not a separate tool mode* — the primitives (workweaves, sync, `--retire`, branch records) compose into the pattern directly.

The shape:

```bash
# Human, from the primary weave:
rwv workweave create agent-refactor
# Hand the path ../.workweaves/web-app--agent-refactor/ to the agent
# (workweaves live at <parent>/.workweaves/<project>--<name>/ — by default a sibling
# of the weave root, not a child).

# Agent works in that workweave:
cd ../.workweaves/web-app--agent-refactor
# ... edits, tests, commits across member repos ...

# Bring it home, with one verb (records CWD's member tips in the landing, then lands and deletes):
rwv land --retire
```

`rwv land --retire` is the landing verb (`rwv land` records the initiating workweave's member tips in the landing's own project commit, so an explicit `rwv lock --commit` beforehand is only needed if you want to inspect or checkpoint the lock before landing). `rwv land` lands into the target the feature's record names; `--retire` deletes the workweave after the landing succeeds. See [bring workweave work home](../../how-to/bring-workweave-work-home.md) for the full ceremony and conflict recovery.

Three properties make this pattern work:

1. **Isolation from human state.** The agent's workweave has its own `node_modules/`, `.venv/`, `target/`. The human's in-progress edits in the primary weave can't disturb the agent's build, and vice versa. Repos with `role = "reference"` get a worktree like every other repo, with read-only tracked files. Where the filesystem allows, a workweave's files share storage with another workspace's copy — by copy-on-write clone, or for a `reference` repo's read-only files by hard link — so a large study-material tree (e.g. a 270 MB upstream codebase) is not duplicated into every workweave, and neither side's edits reach the other.
2. **Project context preserved.** Unlike "clone a repo into a tempdir," the agent sees the *full* workspace — every repo at the project's lock, with `package.json` workspaces / `go.work` / `Cargo.toml [workspace]` wired up. Cross-repo imports work, integration tests work, the agent's refactors can span repos.
3. **Verification, then landing.** The human inspects the workweave's state (`rwv -w web-app--agent-refactor log --against main --diff`) before running `rwv land --retire` from inside the workweave. `land` lands the workweave's feature into its target — composed in the workweave, then fast-forwarded into the primary. Asymmetric in cost: the workweave absorbs the target's latest state in step 1 (mostly a no-op on the happy path); then the target fast-forwards to the workweave's tip.

### When an agent's landing stops

A landing that meets a conflict stops with exit status `1`, keeps the workweave, and records the operation. `rwv status` names it and the two commands that end it, and with `--json` each repo the operation stopped in carries `mid_op`. The agent resolves the named file, marks it resolved, and runs `rwv land --continue`; or it runs `rwv abort`, which restores every repo either workspace touched and keeps whatever it discards as a backup, so nothing the agent did is lost. `rwv doctor` reports an operation left half-done as `op-stopped` and repairs nothing about it: another process may be resolving it.

### Dedicated long-lived agent workweaves

The pattern generalizes to a *semi-persistent* agent workweave: a workspace that lives across many agent sessions, acting as the gravity well where agent work consolidates before the human decides to bring it all the way home to primary.

The human works in the primary weave. The agent works in a dedicated agent workweave (materialized at `<parent>/.workweaves/web-app--agent/` — by default a sibling of the weave root). Periodically the human reviews the agent workweave's state and runs `rwv land` from inside it to land accumulated work. Less periodically, the agent runs `rwv sync` from inside the agent workweave to absorb upstream changes the human has made.

This recommended pattern composes from existing primitives — there is no special "agent weave" type. A workweave created from the agent workweave records it as its target, so `rwv land` from a feature workweave lands into the agent workweave's branch, which is the flow direction you want.

## What this lens is *not* about

This lens is the *operator's* view of agent delegation. It does not propose:

- A "rwv agent" subcommand or runtime. Agents drive the existing verbs via `rwv explain` reflection and `--json` consumption.
- A new "agent" role separate from `owned`/`fork`/`dependency`/`reference`. The existing role taxonomy is the safety boundary.
- A managed agent harness. Existing harnesses (Claude Code, Cursor, Copilot, AGENTS.md-aware tools) drive `rwv` directly.

Where the tool already has agent-shaped surface (`rwv prime`, `rwv explain`, the `--json` envelope), it's described as current behavior. Where the recommended workflow goes beyond the tool (dedicated agent workweave, gravity-well pattern), it's marked as a recommended pattern composed from existing primitives.

## The shape, in one paragraph

Agents take a path, not a session. The landed tool surface — `rwv prime` for discovery, `rwv explain` for JIT reflection, `rwv setup claude` for context and worktree-lifecycle hooks, the `--json` envelope for structured output, and roles as a machine-readable safety boundary — gives a harness everything it needs to drive a multi-repo workspace without scraping help text. The recommended workflow pattern is to give the agent its own workweave: isolation from human state, full project context preserved, verification then landing via `rwv land --retire`.

## Related

- [Workspace lens](./workspace.md) — the project-as-coordination-entity model
- [Monorepo lens](./monorepo.md) — workweaves as parallel-work primitive
- [Hand task to agent](../../how-to/hand-task-to-agent.md) — the operational recipe
- [Workweave hierarchy](../joints/workweave-hierarchy.md) — the record that says where a branch lands, and the workweave a branch was created from as provenance
- [Sync semantics](../joints/sync-semantics.md) — phase model, `--retire`, parallel sync
- [reference/cli — Scripting helpers](../../reference/cli.md#scripting-helpers) — `prime`, `resolve`, `explain` side by side
