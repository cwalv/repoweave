# rwv explain — index

Per-verb agent-oriented reflection. Each entry below has a markdown bundle describing the verb's purpose, invocation, output shape, exit codes, and examples. JSON-capable verbs name the JSON Schema of their `--json` output by its URL; `rwv explain <verb> --schema` prints the bundle with each schema in full.

Usage:

```
rwv explain <verb>
rwv explain <verb> --schema
```

## Verbs

### Join a project

- **clone** — clone a project and each member at the commit rwv.lock pins; exit status 3 when a member is left unpinned (`--json` available)
- **init** — create a new project and activate it
- **adopt** — move projects of another weave, with their member clones, into this one, and re-point their workweaves at it (`--json` available)

### Work

- **workweave** — create, delete, or list workweaves for a project (`--json` available)
- **status** — per-repo workspace state (branch, tip, lock, relation) (`--json` available)
- **log** — the VCS's log per repo, or the commits beyond a weave branch's pins (`--json` available)
- **branch** — create a weave branch, record how a weave branch is used, list the weave branches with their records, rename one, or delete one (`--json` available)
- **switch** — put the project repo on a weave branch and align the members to it, or detach the workspace at a revision

### Take in newer work

- **pull** — fetch, fast-forward the project branch to its upstream, then update the members (`--json` available)
- **sync** — take the target's new work into this feature, or merge another weave branch in (`--json` available)
- **fetch** — the pruning fetch of every remote of every repo; moves no branch, checkout or lock (`--json` available)
- **update** — clone missing members and align the rest to rwv.lock; with --remote, advance each repo to its branch HEAD and re-snapshot the lock (`--json` available)
- **cherry-pick** — port one project commit onto this feature: copy member ranges, carry dependency pins, commit the relock (`--json` available)

### Land

- **land** — land this feature into its record's target: compose here, then fast-forward the target (`--json` available)
- **lock** — record where each member's checkout is as its pin, moving a pin forward only (pure local; no network)

### Publish

- **push** — publish member repos then the project repo to shared remotes (`--json` available)

### When an operation stops

- **abort** — roll the operation in progress (sync, land, pull, update --remote, cherry-pick, adopt) back, from any workspace it touched (`--json` available)
- **restore-point** — list, drop or prune the restore points kept before a step that would leave a commit or an edit unpreserved (`--json` available)

### Take back a finished one

- **undo** — take a finished verb back in every repo it changed, from its entry in the operation log

### Check the weave

- **doctor** — convention-violation checks (orphans, drift, stale locks) (`--json` available)

### Configure a project

- **member** — add a repo to the active project, remove one, pin one at a commit, or change a member's branch, url, role or submodule setting
- **integration** — turn an integration on or off, or set one key of its table in the project's rwv.toml
- **activate** — set the active project, create symlinks, run integration install hooks
- **materialize** — settle drift, clean up disabled integrations, repair weave-root symlinks, and run integration install hooks for the presented project, without selecting anything

### Stop using rwv

- **leave** — stop using rwv and jj on repositories, and keep every branch, commit and edit, those set aside too (`--json` available)

### Agents and scripting

- **prime** — agent-oriented orientation context for the workspace
- **explain** — per-verb JIT reflection (this verb)
- **resolve** — print the root of the workspace this invocation resolves to
- **setup** — register rwv's hooks with a coding agent for this user

### Bundled plugins

- **each** — run one command in each repo of the checkout (bundled plugin) (`--json` available)

`completions` has no bundle; `rwv completions --help` describes it.

`rwv explain <token>` serves the entry for a refusal token, a `rwv doctor` finding kind, or a VCS error kind. `rwv explain <kind>/<sub-kind>` serves the entry for a finding's sub-kind.
