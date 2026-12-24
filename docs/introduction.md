# Introduction

**Monorepo ergonomics without the monorepo, built for parallel agents.** **repoweave** coordinates work across repositories that share a project — from a ten-repo polyrepo down to a single `owned` member repo paired with a `projects/<name>/` coordination envelope, read-only `reference` repos, and parallel agent workweaves. It gives you:

## Core vocabulary

These terms recur throughout the docs and are used below before their sections:

- **primary weave** — the weave you cloned or initialized, as opposed to a workweave made from it.
- **weave** — a repoweave workspace; a directory containing `projects/` and cloned member repos.
- **workweave** — a worktree-derived sandbox of a weave (isolated parallel cross-repo work) on its own branch.
- **feature** and **declared** — the two modes a project branch is recorded in. A feature lands into a target branch; a declared branch's members follow the branches its `rwv.toml` entries name. A release line is a declared branch.
- **record** — what a weave branch stores about itself: its mode (feature or declared), the branch it lands into, and its `history` setting. `rwv branch set-mode` writes it and `rwv status` shows it on its `record:` line.
- **history** — the setting on a target branch that says how a landing joins work to it: `linear` (rebase), `merge` or `ff-only`. See [records and modes](./explanation/joints/branch-records.md).
- **registry** — the first segment of a member repo's path (`github`, `gitlab`, `bitbucket`, `local`), naming where it lives.
- **landing** — `rwv land`: a feature's work composed onto its target, with one project commit recording every member's tip.
- **project** — the small coordination repo under `projects/<name>/`, carrying `rwv.toml` and `rwv.lock`.
- **member repo** — a repo listed in a project's `rwv.toml`. The repos you actually work in; regular clones at `<registry>/<owner>/<repo>/`.
- **lock** (`rwv.lock`) — pins each member repo to a specific 40-character commit SHA. Derived from member-repo tips; never edited by hand.

For the full vocabulary, see [reference/glossary](./reference/glossary.md).

- **A committable manifest and lock.** `rwv.toml` says which repos belong; `rwv.lock` pins every revision. `sha256sum rwv.lock` is the project fingerprint — the multi-repo equivalent of `git rev-parse HEAD`.
- **One command reproduces the workspace.** `rwv clone <url>` clones the project and every repo it lists at its pinned commit, surfaces ecosystem workspace files at the weave root where they apply, and runs install commands. For toolchain pins, env activation, or full OS-level reproduction, drop a `.mise.toml` / `.envrc` / `devcontainer.json` into the project repo (they're cross-cutting artifacts) — `rwv clone` carries them with everything else. See [adjacent-tools](./adjacent-tools.md).
- **A dedicated `projects/<name>/` envelope for intent and cross-cutting artifacts.** Keeping `rwv.toml`, `rwv.lock`, deliberative design records, issue trackers, `CLAUDE.md`, operational scripts, k8s manifests, devcontainer configs, `.mise.toml` toolchain pins, and Nix flakes in `projects/<name>/` gives them versioned correspondence with your code without polluting any product repository's commit history or public landing page — and they come along on every `rwv clone`.
- **Isolated parallel work via workweaves.** Worktree-derived sandboxed copies of the whole workspace, each on its own branch, with automatic copy-on-write file sharing where the filesystem supports reflinks. Use them for features, PR review, hotfixes on a release line, or agent sandboxes; the primary weave stays undisturbed.
- **Landing as one verb.** `rwv land --retire` brings a workweave home: it composes the work onto the branch its record lands into as that branch's `history` setting says, records every repo's new revision in one project commit, fast-forwards the target, and deletes the workweave. `rwv sync` takes the target's newer work in first when you want to test against it; `rwv pull` and `rwv push` take in and publish the team's work.
- **Branches and release lines without special support.** A weave branch is a **feature** (work that lands into a target) or **declared** (members follow the branches `rwv.toml` names). A release line is a declared branch and a hotfix is a workweave that lands into it: [maintain a release line](./how-to/maintain-a-release-line.md).
- **A bounded surface for automation.** `rwv prime` advertises the workspace; `rwv explain <verb>` returns a markdown bundle naming the verb's JSON Schema (`--schema` prints it in full); `rwv setup claude` registers both `SessionStart`/`PreCompact` context hooks and `WorktreeCreate`/`WorktreeRemove` lifecycle hooks so `claude --worktree` creates a full multi-repo workweave; roles (`owned` / `fork` / `dependency` / `reference`) surface repo change-resistance (`reference` repos have read-only tracked files on disk; `dependency` repos are writable but excluded from `rwv push` by default); workweaves isolate the blast radius. Together they give an agent harness everything it needs to drive the workspace without scraping help text.
- **Local cross-repo imports where languages line up.** Generated workspace files (`Cargo.toml [workspace]`, `go.work`, `package.json` workspaces, `pyproject.toml [tool.uv.workspace]`, ...) mean a change in a shared library is immediately visible to its consumer — no publish step during development.
- **Built-in failure recovery and drift repair.** Every `rwv sync`, `rwv land`, `rwv cherry-pick` and merging or resetting `rwv pull` and `rwv update --remote` takes starting states first, so a stop ends in `--continue` or in `rwv abort`, which restores every touched repo to its exact pre-operation state and keeps whatever it discards as a restore point. `rwv doctor` detects workspace drift and `--fix` repairs what a verb can. Destructive overrides are narrowly scoped flags that name what they give up (`--discard-unlanded`, `--reset-to-upstream`).
- **Near-zero exit cost.** Member repos stay ordinary git clones at `<registry>/<owner>/<repo>/` with untouched history, while `rwv.lock` and ecosystem workspace files live in `projects/<name>/` and surface at the weave root via symlinks. Delete each workweave with `rwv workweave delete` first, which removes its worktrees from the clones; then deleting `projects/`, `.rwv-active`, and the root symlinks leaves plain standalone git clones behind — you can walk away from `rwv` at any time without migrating your repositories back out. `rwv leave --all`, run first, takes rwv's log of operations and a jj store out of every clone, and puts what only jj listed on a branch ([Stop using rwv](./how-to/stop-using-rwv.md)). Two traces stay in the clones: a `reference` member's tracked files have no write bits until you restore them (`chmod -R u+w <member>`, or `attrib -R <member>\* /S` on Windows), and the refs under `refs/rwv/` that `rwv abort` and the restore points keep for recovery remain until you delete them.

The repos themselves stay independent — separately ownable, with normal git history. repoweave is a coordination layer, not a monorepo migration. You still commit and push per repo; the project lock and ecosystem wiring make that feel less expensive than it usually does.

The fundamental unit is the **project**: a small repo at `projects/<name>/` carrying a manifest (`rwv.toml`) of which repos belong to the project, a lock (`rwv.lock`) pinning their revisions, and any cross-cutting docs. `rwv clone <project-url>` clones the project repo and every repo it lists; one command, reproducible workspace.

## The workflow

1. **Join.** `rwv clone <url>` clones the project and every repo it lists at the commits `rwv.lock` pins.
2. **Work in a workweave.** `rwv workweave create <name>` makes an isolated copy of the whole workspace on a feature branch. Commit in each repo with your VCS.
3. **Take in newer work.** `rwv pull` brings the team's published work into your weave and aligns every repo to the lock it holds; `rwv sync` takes the target's newer work into a workweave before you land.
4. **Land.** `rwv land --retire` composes the work onto its target, records every repo's revision in one project commit, and deletes the workweave.
5. **Publish.** `rwv push` publishes the member repos first, then the branch's record, then the project repo.
6. **When something stops.** A landing, sync, cherry-pick, or merging pull or update that meets a conflict stops with its record kept. Resolve the file and run the verb with `--continue`, or run `rwv abort` to put every repo back. `rwv status` names the operation and the two commands that end it.
7. **Check the weave.** `rwv doctor` reports drift (a checkout that disagrees with its pin, a missing ecosystem tool, a leftover operation, a stale generated file); `rwv doctor --fix` repairs what a verb can.

Pins move only by a verb that says so: `rwv lock` and `rwv land` record where members are, `rwv update --remote` advances them to their branch tips, and `rwv member pin` sets one at a revision you choose, forward or backward. A pin is not a checkout: a member committed past its pin shows as `ahead` in `rwv status` until a lock records it. The [tutorial](./tutorial.md) runs all of this once, end to end.

## Install

**Prerequisites:** git 2.43 or newer on `$PATH`; `rwv` refuses to run a repository verb with an older one. On Windows, enable **Developer Mode** (or run from an elevated shell) so `rwv` can create workspace symlinks.

- **Quick install (Linux/macOS):** `curl -fsSL https://cwalv.github.io/repoweave/install.sh | sh`
- **Homebrew (macOS/Linux):** `brew install cwalv/tap/repoweave`
- **Pre-built binaries:** download from [GitHub Releases](https://github.com/cwalv/repoweave/releases) (Linux x86_64/aarch64, macOS x86_64/aarch64, Windows x86_64)
- **Cargo** (not published to crates.io; builds from this repo): `cargo install --git https://github.com/cwalv/repoweave`
- **pip / uvx:** `pip install repoweave` (or `uvx repoweave`)

## Who is this for?

You'll get the most out of repoweave if any of these describe your setup:

- A product that spans **two or more repos** that have to work together.
- Even a **single `owned` member repo paired with a `projects/<name>/` coordination repo, read-only `reference` repos, and parallel agent workweaves** — keeping design records, issue tracking, and `CLAUDE.md` versioned alongside the product without cluttering its public commit history, while giving each agent session an isolated workweave with transactional `rwv land --retire` landing and `rwv abort` to take a stopped one back.
- A **single product whose source build needs sibling clones** — your README says "clone these seven repos next to this one" but nothing pins the revisions.
- A **shared internal library** consumed by other repos in your project.
- An ambition to do **agent-driven refactoring** across repos with safe blast radius.
- An existing **polyrepo setup** suffering from "wrong-version clone" ambient confusion.
- **Cross-cutting artifacts** (scripts, manifests, demos, decision records) that have nowhere obvious to live.

The unit is *repos your dev environment depends on*, not *repos under your project directory*. A project that looks like one repo from the outside can still be a strong fit if its workflow pulls in sibling references, coordination state, or parallel agent sandboxes.

## Where to start

Three doors in, depending on what shape "the problem" has for you.

### "I have a folder full of clones and no idea which ones are right"

Start with the [workspace lens](./explanation/lenses/workspace.md). It explains how repoweave moves the source of truth for a development environment out of human memory and into a versioned project repo — and what that gets you.

Then walk through the [tutorial](./tutorial.md): clone a project, take in the team's work, change it in a workweave, land and publish.

### "I want monorepo speed without a monorepo"

Start with the [monorepo lens](./explanation/lenses/monorepo.md). It pitches the zero-version-change workflow, workweaves as isolation-without-silos, `rwv land` as bring-it-home, and the project's committed lock as what "stable" means across repos.

Then read [create a feature workweave](./how-to/create-feature-workweave.md), [bring workweave work home](./how-to/bring-workweave-work-home.md) and [maintain a release line](./how-to/maintain-a-release-line.md) for the operational patterns.

### "I want agents to drive my multi-repo project safely"

Start with the [agent lens](./explanation/lenses/agent.md). It covers the agent surface (`rwv prime`, `rwv explain`, the `--json` envelope, roles as an allow-list) and the recommended workflow pattern: give the agent its own workweave, review it, land the result.

Then read [hand task to agent](./how-to/hand-task-to-agent.md) for the harness recipe.

## How the docs are organized

| | What you want | Where to go |
|---|---|---|
| **Tutorial** | A first walkthrough | [tutorial.md](./tutorial.md) — one path, no choice points |
| **How-to** | A focused recipe | [how-to/](./how-to/index.md) — task-shaped, terse |
| **Explanation** | The "why" and the model | [explanation/](./explanation/index.md) — perspectives plus cross-cutting concepts |
| **Reference** | Lookup-shaped facts | [reference/](./reference/cli.md) — verbs, file formats, roles, glossary, integrations |

To report a bug, request an integration, or ask a design question, open a [GitHub issue](https://github.com/cwalv/repoweave/issues).
