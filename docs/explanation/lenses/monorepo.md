# Monorepo speed without migration

> Monorepo ergonomics, polyrepo sovereignty.

This lens is about getting the development velocity and atomic feel of a monorepo while keeping repositories independent, separately ownable, and free of the costs that come with vendoring everything into a single tree.

Pick this lens up if you've ever lost an iteration to the version-bump dance: edit lib → commit → tag → wait for CI → bump consumer → reinstall, just to verify a two-line fix. Or if your "project" has drifted across repos onto incompatible versions of a shared internal library and nobody noticed until the build broke.

## The zero-version change

In a monorepo, you change a library and its consumer in the same commit. In a polyrepo, the typical workflow forces a version dance for every iteration — even when you know the change is small and the consumer is going to be fine.

repoweave eliminates the development-time version dance by generating ecosystem workspace files (`package.json` workspaces, `go.work`, `Cargo.toml`'s `[workspace]`, etc.) that point at the local clones. To the build tool, the member repos *are* the workspace members — it doesn't look on the registry for `@chatly/protocol`, it looks in `github/chatly/protocol/` on disk. This holds where the ecosystem can legally represent the active repos as one workspace; repos that declare their own nested workspace root (a Cargo limitation) must be opted out and are resolved via the registry instead (see [cargo-workspace opt-out](../../reference/integrations/cargo-workspace.md#nested-workspaces)).

```mermaid
flowchart LR
    subgraph Before["Before: every dev iteration"]
        L1[shared lib]
        R1[(registry)]
        CA1[consumer A]
        CB1[consumer B]
        L1 -->|"bump + publish"| R1
        R1 -->|"reinstall"| CA1
        R1 -->|"reinstall"| CB1
    end

    subgraph After["After: workspace files point at local clones"]
        L2[shared lib<br/>local clone]
        CA2[consumer A]
        CB2[consumer B]
        L2 -->|"import"| CA2
        L2 -->|"import"| CB2
    end
```

The iteration loop collapses from minutes (or hours) down to seconds:

```bash
cd github/chatly/protocol
# edit the schema
cd ../server
cargo test --workspace             # picks up the new protocol immediately
```

No bump, no publish, no install. This collapses the feedback loop enough that small, iterative refactors that would otherwise be "too much work" become the default.

### Three cadences, stacked

"Eliminates the version dance" is true at dev-iteration time, but the win is bigger than that — it amortizes across three distinct cadences:

| Cadence | Frequency | Version dance? |
|---|---|---|
| **Dev iteration** (edit-test-iterate) | Many per day | None. Workspace points at local clones. |
| **Project release / deploy** | Many per week | None. The project's `rwv.lock` *is* the release artifact: it pins every member repo at a specific 40-character commit SHA. Cutting a tag on the project repo names a coherent multi-repo state without bumping any member-repo version. |
| **External-consumer release** of a member repo | Monthly, quarterly, or on demand | The dance lives here, at the *external consumer's* cadence. |

For member repos with no external consumers — common in proprietary projects where most repos are services or internal components — no semver is needed at all; the project lock is sufficient. For repos that do publish externally, the dance moves from every-dev-iteration cadence (painful) to external-consumer cadence (rare, usually negligible).

Ecosystem tools (Cargo, Go, npm) catch incompatible bumps during development — you discover constraint mismatches in the workspace before publishing, not after. See [release a package](../../how-to/release-a-package.md) for the external-release recipe.

## What "stable" means across repos

In a monorepo, "the tip" is a single SHA. In a polyrepo, "the tip" is a moving target across N repos. What does "stable" mean when your system spans ten repositories that each move independently?

repoweave's answer is the project repo and its lock. `rwv.lock` captures the git revision of every member repo at an exact 40-character SHA, while ecosystem lockfiles (`Cargo.lock`, `package-lock.json`, `uv.lock`) live alongside it in `projects/<name>/` to pin external package dependencies. `sha256sum rwv.lock` is the cross-repo git fingerprint: two operators with the same checksum pin the same commit in every member repo, which is the state a fresh `rwv clone` reproduces. A pin is not a checkout — a member committed past its pin shows as `ahead` in `rwv status` until `rwv lock` records it.

Branches and tags in the project repo each carry their own committed `rwv.lock`. A `main` branch's lock points at one set of cross-repo tips; a `stable` branch's lock points at a vetted set; a release tag's lock names the set that shipped. Stable cross-repo tips are defined at the project layer, not invented per-repo (see [lock-as-derived](../joints/lock-as-derived.md)). A **release line** is the same idea made durable: a project branch recorded `declared`, whose entries name a branch of their own for the members that must not follow `main`. Hotfixes are workweaves that land into it, and fixes port between lines with `rwv cherry-pick` ([maintain a release line](../../how-to/maintain-a-release-line.md)). A fix-forward CI model becomes natural — CI advances the lock on a vetted branch as integration tests pass, downstream consumers fast-forward to the new lock.

## Workweaves: isolation without silos

Traditional isolation means cloning a repo into a temp folder — but then you lose the rest of the project context. The `git worktree` primitive solves this for one repo; repoweave extends the pattern across the project.

A **workweave** is a worktree-derived copy of an entire workspace, made and unmade with `rwv workweave create` and `rwv workweave delete`. Every member repo gets a git worktree, on a flat minted branch (`<project>--<workweave>`) for an `owned` or `fork` member of the default feature and detached at its pin otherwise; a `role = "reference"` repo's tracked files are read-only on disk, and file storage is shared automatically via copy-on-write reflinks (or hardlinks for read-only `reference` files on Linux) where the filesystem supports them. Ecosystem workspace files authored in `projects/<name>/` are surfaced to the workweave root via symlinks; `node_modules/`, `.venv/`, and `target/` are per-workweave. The primary weave stays undisturbed.

Where this pays off day-to-day:

- **Cross-repo feature branch** without contaminating your main workspace. Edit `protocol` and `server` in an isolated workweave side by side.
- **PR review** in isolation. Check out a PR's branches into a fresh workweave, run the build, throw the workweave away — no `git stash`, no dependency-state corruption.
- **Agent sandbox.** Give an agent a workweave so its experimental refactors are quarantined from the human's in-progress edits. See the [agent lens](./agent.md).
- **Parallel projects.** Work on two projects without `rwv activate` churn. A workweave on `mobile-app` lives alongside the primary weave on `web-app`.

Workweaves can be nested — `rwv workweave create` run from inside a workweave forks from it: the workspace the verb runs in is the parent, which is also how an existing workweave is duplicated. The result is a tree: primary → workweave → child workweave. Workweaves are not required to be ephemeral. A long-lived workweave (e.g., one that tracks the latest released lock, or an "agent gravity well" workweave) is a fine pattern. The model is a tree of workspaces with a flow direction, not a strict ephemeral-only discipline. See [workweave hierarchy](../joints/workweave-hierarchy.md) for the tree model.

## `rwv sync` and `rwv land`: bringing the work home

In a monorepo, "merging your feature back to trunk" is one operation. In a polyrepo, it's N operations across N repositories — each with its own conflict potential.

repoweave's surface is a direction-explicit verb pair:

- **`rwv sync`** — a feature takes in the new work of the branch it lands into: each member from the branch it will land on, then the project branch, then the relock, as the target's `history` setting says (under `linear` the feature's own commits end up on top; under `merge` the target's work is merged in). Only the workspace you run it in changes. Use it to build and test against what landed since you started; work built on a line the target has left is refused before anything moves.
- **`rwv land`** — the feature lands into its target. The workspace first composes its commits onto the target as the `history` setting says (a rebase under `linear`, a merge commit under `merge`, a refusal under `ff-only` where a rebase is needed); one project commit records every member's tip; then the target fast-forwards. Both workspaces change.

Every refusal is judged before anything moves, and a landing that stops on a conflict keeps its record: `rwv land --continue` resumes it, `rwv abort` takes it back whole. `rwv pull` and `rwv push` move the same work between machines: pull takes in what the team published, push publishes members first and the project repo last.

`rwv.lock` is never merged as text. rwv's own merges and replays recompute it fresh every time, and a `git merge` you run by hand merges it through the lock merge driver `rwv init` and `rwv clone` set up, pin by pin, leaving a conflict rather than picking a side when pins diverge. A project repo not set up that way is refused by every verb that writes it, naming `rwv doctor --fix`. See [sync semantics](../joints/sync-semantics.md) and [lock-as-derived](../joints/lock-as-derived.md).

For the common case — work in a feature workweave, bring it home — the one-liner is:

```bash
cd ../.workweaves/web-app--payments
rwv land --retire
```

`rwv land --retire` lands the workweave's feature into its record's target and deletes the workweave on success. See [bring workweave work home](../../how-to/bring-workweave-work-home.md).

## Collective coordination, not VCS replacement

repoweave is a coordination layer, not a VCS wrapper. Two things follow from that distinction:

**Global visibility, local control.** `rwv status`, `rwv doctor` give a bird's-eye view across N repos — branches, tips, lock relations, drift detection. You don't have to round-robin through repositories to find out where things stand.

Ordinary VCS commands stay first-class inside each member repo: `git commit`, `git log`, `git diff` work exactly as they always do, and rwv wraps none of them. What rwv adds is the project layer: `rwv branch` and `rwv switch` move the project repo and every member together, because a branch of the weave is not a branch of one repo. rwv integrates between project branches because labels make that cross-repo; per-repo porcelain on one member stays the VCS's.

For *coordinated* cross-repo operations where the value is in the coordination — role-aware push policy, lock-precondition checks, manifest-aware ordering — `rwv push` earns its keep. For ad-hoc bulk operations where the coordination is just "do this in each repo," `rwv each` — a plugin, not a core verb — is the right shape. See [verb-vs-composition](../joints/verb-vs-composition.md) for the design principle and [run a command across repos](../../how-to/run-a-command-across-repos.md) for canonical recipes.

The gita integration is an opt-in alternative for users who prefer a dedicated multi-repo CLI with "summary sugar"; see [reference/integrations/gita](../../reference/integrations/gita.md).

## Atomic-ish project snapshots

`rwv lock` snapshots every member repo's git `HEAD` into `projects/<name>/rwv.lock`, while ecosystem lockfiles (`Cargo.lock`, `package-lock.json`, `uv.lock`, etc.) are maintained alongside it in `projects/<name>/` by integration install hooks. Committed together in the project repo, they pin both layers — which commit of each member repo and which versions of external dependencies — so reproducing the project repo's commit reproduces the whole world.

This is monorepo atomic-ness without monorepo storage cost. Committing each repo and recording the lock are two phases, not atomic the way a single monorepo commit is, but a landing does both: `rwv land` records every member's tip in the project commit it makes, and the result is the same coherent point-in-time snapshot of the entire system.

Outside a landing, `rwv lock` is idempotent and `rwv lock --commit` makes recording the lock a single step.

## The exporter tax: sharing a slice

There is one act where the monorepo's costs concentrate into visible tooling: **sharing a slice of it with the outside world** — open-sourcing a component, publishing an SDK, giving a partner team a buildable subset.

An exporter is the tax a system pays when its *unit of composition* differs from its *unit of sharing*. A monorepo composes in directories, but the world shares in repos — git has no per-path access control, and nobody clones the whole tree. So crossing the boundary requires copying and translating: compute the dependency closure, generate a standalone root manifest, vendor the third-party code, erase path-based identity (provenance doesn't survive the translation), and re-run the pipeline on a schedule to keep the export fresh. Meta's ShipIt and Google's Copybara are entire toolchains that exist to pay this tax; every "synced periodically from our monorepo" repo on GitHub is a receipt. Accepting contributions to the export requires the same machinery in reverse.

In a weave the two units coincide, so the tax vanishes. A shareable slice is just a **project**: an `rwv.toml` listing member repos, roles assigned, a lock naming the blessed combination. Publishing it is an ACL decision per repo plus making the project manifest visible — a *subset*, not a copy. Provenance can't be erased because identity was never path-based to begin with: each member already *is* its upstream, so the backchannel (issues, PRs, independent releases) stays intact. "Accept PRs, or not" is per-repo policy — which is exactly what the role axis expresses.

The same asymmetry read from the other side: a monorepo pays the exporter tax per boundary, lossily, on a schedule; a weave pays a reconciliation tax instead — continuous, automatable (`rwv sync`, `rwv doctor`), and lossless. See [Alternatives](../../comparison.md) for where that trade-off bites in practice.

## Where the monorepo equivalence holds (and where it doesn't)

A useful heuristic for staying inside the monorepo-ergonomics envelope:

> If you can't do it in a monorepo, you probably shouldn't do it in a weave.

Examples of things this rules out by analogy:

- **You can't cherry-pick between sibling branches of a monorepo subtree to share work** without going through trunk. Likewise, don't cross-pick between sibling workweaves. Coordinate through the branch both land into (`rwv sync` takes it in, `rwv land` lands into it).
- **You can branch a whole monorepo at once.** The weave equivalent is a project-level branch: `rwv branch create <name>` makes the project branch and a matched branch in every `owned` and `fork` member in one step.

The heuristic is a guideline, not a hard rule. Two patterns worth being explicit about:

**Long-lived workweaves are fine** when the flow direction is clear. A persistent workweave that always tracks the latest released lock is a reasonable architecture, not an anti-pattern. Where a branch lands is its record, not the workweave it was created from; the discipline is just "land where the record says and don't cross-pick."

**Cross-repo branch-name consistency is a UX direction, not a hard rule.** Having `main` everywhere (or all `develop`) reduces cognitive load — but if some member repo's branch is `master` and another's is `trunk`, the workspace still works. The real UX gap is the absence of a one-verb cross-repo branch operation, not the names themselves.

## Guidelines

A few discipline-level patterns that keep a weave inside monorepo-ergonomics territory:

- **Land where the record says.** A feature records the branch it lands into, written by the spelling that created or opened it; bare `rwv sync` takes that branch in and bare `rwv land` lands into it. The workweave a branch was created from is provenance, and no verb reads it to decide where work goes. Landing a feature somewhere its record does not name is a named one-run `--target`, not a habit.
- **Don't cross-pick between sibling workweaves.** Coordinate through the branch both land into. Cross-picks are the polyrepo equivalent of branching off a sibling rather than trunk — git lets you do it, but the result is messy history.
- **Long-lived workweaves are good when upstream/downstream is clear.** A persistent workweave with an explicit "this syncs from primary" or "this is the workweave everyone else syncs from" role is fine; an ambiguous long-lived workweave that's neither tracking nor tracked is a recipe for drift.

These are *guidelines*, not enforced constraints. The tool warns where it can (skip-rebase, sibling sync); the rest is operator awareness. See [workweave hierarchy](../joints/workweave-hierarchy.md) for what the tool tracks vs. what is discipline.

## The shape, in one paragraph

Workspace wiring eliminates the development-time version dance: edit a library, test its consumer, no bump or publish needed. `rwv.lock` captures the cross-repo state as a single fingerprint. Workweaves give you isolated parallel work without losing project context — your feature, the PR you're reviewing, the agent's sandbox, all coexist with the primary weave undisturbed. `rwv sync` and `rwv land` move work between workspaces — absorbing incoming state in one direction, landing outgoing commits in the other — and `rwv abort` takes a stopped one back. Underneath, repoweave is a coordination layer: it manages multi-repo state but stays out of per-repo history, so your VCS keeps its first-class role.

## Related

- [Workspace lens](./workspace.md) — the project-as-coordination-entity model this builds on
- [Agent lens](./agent.md) — the workweave-as-sandbox pattern for automation
- [Lock-as-derived](../joints/lock-as-derived.md) — why the lock pins exact SHAs and is never merged
- [Sync semantics](../joints/sync-semantics.md) — the phase machine, abort, and snapshot-read contracts
- [Workweave hierarchy](../joints/workweave-hierarchy.md) — the tree model, flow direction
- [Verb-vs-composition](../joints/verb-vs-composition.md) — what earns an `rwv` verb
