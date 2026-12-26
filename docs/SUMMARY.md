# Summary

- [Introduction](./introduction.md)
- [Tutorial](./tutorial.md)

# How-to

- [Overview](./how-to/index.md)
- [Create a project](./how-to/create-a-project.md)
- [Switch projects](./how-to/switch-projects.md)
- [Bootstrap a machine around a project](./how-to/bootstrap-a-machine.md)
- [Move a weave](./how-to/move-a-weave.md)
- [Move members between projects](./how-to/move-members-between-projects.md)
- [Bring a project in from another weave](./how-to/adopt-a-project.md)
- [Add a repo](./how-to/add-a-repo.md)
- [Migrate from submodules](./how-to/migrate-from-submodules.md)
- [Run a command across repos](./how-to/run-a-command-across-repos.md)
- [Create a feature workweave](./how-to/create-feature-workweave.md)
- [Bring workweave work home](./how-to/bring-workweave-work-home.md)
- [Maintain a release line](./how-to/maintain-a-release-line.md)
- [Recover from a sync conflict](./how-to/recover-from-sync-conflict.md)
- [Resume or abort a mid-op sync](./how-to/resume-or-abort-mid-op-sync.md)
- [Push a cross-repo feature](./how-to/push-cross-repo-feature.md)
- [Review a PR with a workweave](./how-to/review-pr-with-workweave.md)
- [Hand a task to an agent](./how-to/hand-task-to-agent.md)
- [Cache builds across workweaves](./how-to/cache-builds-across-workweaves.md)
- [Build non-Bazel repos with Bazel as one monorepo](./how-to/build-non-bazel-repos-with-bazel.md)
- [Release a package](./how-to/release-a-package.md)
- [Add an integration](./how-to/add-an-integration.md)
- [Reconcile repos with the lock](./how-to/reconcile-repos.md)
- [Regenerate ecosystem workspace files](./how-to/regenerate-ecosystem-files.md)
- [Recover work an abort, a delete or a reset discarded](./how-to/recover-discarded-work.md)
- [When something goes wrong on jj](./how-to/recover-on-jj.md)
- [Release a hold nothing can end](./how-to/release-a-hold-nothing-can-end.md)
- [Upgrade to a new rwv on an existing weave](./how-to/upgrade-rwv.md)
- [Write a plugin](./how-to/write-a-plugin.md)
- [Stop using rwv](./how-to/stop-using-rwv.md)

# Perspectives

- [Overview](./explanation/index.md)
- [Multi-repo workspaces](./explanation/lenses/workspace.md)
- [Monorepo speed without migration](./explanation/lenses/monorepo.md)
- [Parallel agent orchestration](./explanation/lenses/agent.md)

# Concepts

- [Workweaves & branches]()
  - [Records and modes](./explanation/joints/branch-records.md)
  - [Workweave hierarchy](./explanation/joints/workweave-hierarchy.md)
  - [Workweave lifecycle](./explanation/joints/workweave-lifecycle.md)
  - [Alignment](./explanation/joints/alignment.md)
  - [The deletion rule](./explanation/joints/deletion-rule.md)
  - [Shared-refs drift](./explanation/joints/shared-refs-drift.md)
- [Layout & files]()
  - [Clone topology](./explanation/joints/clone-topology.md)
  - [Weave root as presentation](./explanation/joints/weave-root.md)
  - [Symlinks as structure](./explanation/joints/symlinks-as-structure.md)
  - [File ownership](./explanation/joints/file-ownership.md)
  - [Releases across machines](./explanation/joints/releases-across-machines.md)
  - [Destructive operations](./explanation/destructive-operations.md)
- [Lock & sync]()
  - [Lock-as-derived](./explanation/joints/lock-as-derived.md)
  - [Sync semantics](./explanation/joints/sync-semantics.md)
  - [History and lineage](./explanation/joints/history-and-lineage.md)
  - [Landing](./explanation/joints/landing.md)
  - [Stops and abort](./explanation/joints/stops-and-abort.md)

# Design notes

- [Verb vs composition](./explanation/joints/verb-vs-composition.md)
- [Verb vs vocabulary](./explanation/joints/verb-vs-vocabulary.md)
- [Plugin boundary](./explanation/joints/plugin-boundary.md)

# Reference

- [CLI](./reference/cli.md)
- [Doctor findings](./reference/doctor-findings.md)
- [Refusals](./reference/refusals.md)
- [Migrations](./reference/migrations.md)
- [VCS errors](./reference/vcs-errors.md)
- [Plugin protocol](./reference/plugin-protocol.md)
- [rwv each](./reference/rwv-each.md)
- [Formats](./reference/formats.md)
- [Roles](./reference/roles.md)
- [The jj engine](./reference/jj-engine.md)
- [Glossary](./reference/glossary.md)
- [Integrations](./reference/integrations/index.md)
  - [npm-workspaces](./reference/integrations/npm-workspaces.md)
  - [pnpm-workspaces](./reference/integrations/pnpm-workspaces.md)
  - [go-work](./reference/integrations/go-work.md)
  - [uv-workspace](./reference/integrations/uv-workspace.md)
  - [cargo-workspace](./reference/integrations/cargo-workspace.md)
  - [gita](./reference/integrations/gita.md)
  - [vscode-workspace](./reference/integrations/vscode-workspace.md)
  - [static-files](./reference/integrations/static-files.md)

# Adjacent

- [Adjacent tools](./adjacent-tools.md)
- [Alternatives](./comparison.md)
