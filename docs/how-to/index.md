# How-to guides

Task-shaped recipes. Each page leads with the command; the conceptual model is in the [explanation](../explanation/index.md) section. A first end-to-end session is the [tutorial](../tutorial.md): clone, pull, work in a workweave, land, push, and recover from a stopped landing.

## Day-to-day

- [Create a project](./create-a-project.md) — `rwv init`, adding member repos, enabling integrations, and publishing `projects/<name>/`
- [Switch projects](./switch-projects.md) — `rwv activate` and when to use a workweave instead
- [Bootstrap a machine around a project](./bootstrap-a-machine.md) — `rwv clone <url> <dir>`, then the project's toolchains and its own setup script
- [Move a weave](./move-a-weave.md) — `mv` the weave, then `rwv doctor --fix`
- [Move members between projects](./move-members-between-projects.md) — `rwv member move`, one operation, both projects
- [Bring a project in from another weave](./adopt-a-project.md) — `rwv adopt`, moving a project and its clones without cloning again
- [Stop using rwv](./stop-using-rwv.md) — `rwv leave`, for one repository or the whole weave, with everything you made still there
- [Add a repo](./add-a-repo.md) — URL clones, brownfield adoption, `--new`, submodule recursion, and `rwv member remove`
- [Migrate from submodules](./migrate-from-submodules.md) — replacing `.gitmodules` or `git-repo` `default.xml` with a repoweave project
- [Run a command across repos](./run-a-command-across-repos.md) — `rwv each`, in parallel, by role or path

## Cross-repo features

- [Create a feature workweave](./create-feature-workweave.md) — isolated cross-repo workspace, ephemeral branches, and where workweaves are placed
- [Bring workweave work home](./bring-workweave-work-home.md) — `rwv land --retire`, the target's `history` setting, and landing in two steps
- [Maintain a release line](./maintain-a-release-line.md) — cut a declared line, land hotfixes into it, port fixes between lines, retire it
- [Recover from a sync conflict](./recover-from-sync-conflict.md) — resolving conflicts, resuming with `--continue`, and taking in a diverged project branch
- [Resume or abort a mid-op sync](./resume-or-abort-mid-op-sync.md) — inspecting the op record, `--continue`, and `rwv abort` starting state rollback
- [Push a cross-repo feature](./push-cross-repo-feature.md) — `rwv push`, role policy, and lock-precondition recovery

## Review and agents

- [Review a PR with a workweave](./review-pr-with-workweave.md) — detached PR checkout, build, review fixes, and cleanup
- [Hand a task to an agent](./hand-task-to-agent.md) — `rwv setup claude`, `rwv prime`, and parallel workweave isolation
- [Cache builds across workweaves](./cache-builds-across-workweaves.md) — reflink/hardlink sharing, `sccache`, `pnpm` store, and `uv` cache
- [Build non-Bazel repos with Bazel as one monorepo](./build-non-bazel-repos-with-bazel.md) — overlay modules, a committed `_` link, a surfaced `MODULE.bazel`, plain `bazel` by module pattern

## Recovery

- [Reconcile repos with the lock](./reconcile-repos.md) — `rwv status`, `rwv doctor --locked`, pins, `rwv lock --repo`, and `rwv update` repair
- [Regenerate ecosystem workspace files](./regenerate-ecosystem-files.md) — `rwv doctor --fix` to re-author, `rwv materialize` to settle drift and run hooks
- [Recover work an abort, a delete or a reset discarded](./recover-discarded-work.md) — `rwv restore-point list`, `show`, `restore`, `drop` and `prune`
- [When something goes wrong on jj](./recover-on-jj.md) — for a build with the jj engine: what you see, and `rwv undo`, `abort`, restore points, `doctor` or `leave` as the way out
- [Release a hold nothing can end](./release-a-hold-nothing-can-end.md) — `rwv doctor --fix` with `--forget-gone-workspace`, `--release-unreadable-claims` and `--release-unreachable-claims <path>`
- [Upgrade to a new rwv on an existing weave](./upgrade-rwv.md) — finish or abort operations, install both binaries, `rwv doctor --migrate`, the bridge below the floor, and the standing findings an upgrade leaves

## Release and integration

- [Release a package](./release-a-package.md) — per-ecosystem release recipes and tag workflows
- [Add an integration](./add-an-integration.md) — enabling and disabling integrations in `rwv.toml`
- [Write a plugin](./write-a-plugin.md) — building an `rwv-<verb>` executable that inherits `rwv`'s addressing environment
