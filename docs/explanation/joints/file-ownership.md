# File ownership

Every file rwv manages is governed by two independent axes: **surfacing** (how the file reaches
the weave root) and **content ownership** (who authors the bytes). Together they say
what rwv writes into a file and what it strips back out: `rwv integration set-enabled <name> false`
strips what the integration authored and commits the strip (`rwv materialize` does the same after a
hand edit of `rwv.toml`), and `rwv workweave delete` strips a checkout's regions before taking it
apart.

## Axis 1 — Surfacing (universal)

The committed file lives in the **project repo** (`projects/<project>/`). rwv creates a symlink
from the weave root to it so ecosystem tools find it where they expect (`Cargo.toml`, `go.work`,
`package.json`, …).

This is shared framework infrastructure that every integration uses. Nothing writes to the weave
root directly; the symlink is the delivery layer.

**Committability is what makes hybrid-merge possible.** User-authored content must be versioned.
The project repo is the versioned unit. A tool or rwv writing through the symlink writes into the
committed file — so a merge that preserves the user's `[profile.*]` blocks or `catalog:` section
keeps them in VCS automatically.

Consequences:

- Hybrid integrations must write to the project directory, never the weave root. Reads obey
  the same binding: the directory an integration reads and writes is *derived* as
  `<weave>/projects/<project>` rather than passed in, so no verb can point an integration's `check()` or `verify()` at the root view. That view
  answers a different question — it carries symlinks for the *active* project only, and only for
  files whose source exists — so an integration reading through it inspects another project's file,
  or names a path that exists in neither view for a file that is simply absent.
- A root symlink is removed only when its name is in the owning integration's declared file set
  **and** its `read_link` target resolves to `projects/<project>/<file>`. A name declared by two
  integrations is surfaced once; the first declarer labels it in `rwv doctor`'s findings.
- Surfacing is checked **framework-side**, not per-integration. The same
  `generated_files() ∪ managed_files()` union that drives symlink creation has a second consumer:
  `rwv doctor` asserts every file in the union exists at the weave root as a symlink resolving to
  `projects/<project>/<file>`, and `rwv doctor --fix` re-surfaces any that are missing or
  mis-resolved. This catches divergence the per-integration `verify()` (Axis-2 content drift)
  cannot see — a manual `rm`, an interrupted create, a manifest that gained a file after a
  workweave was created, or an integration enabled in an existing workweave. The repair is a pure
  re-surface (symlink (re)creation bound to the current weave root); it never writes
  `.rwv-active`, so it is valid inside a workweave where `rwv activate` is refused.
- **Surfaced names come in two classes, and only one may cross projects.** A *per-project name* —
  `<project>.code-workspace` — cannot collide with another project's, so two projects' can sit at
  the weave root at once and either may be surfaced at any time. Every other surfaced name is
  *shared*: more than one project produces `Cargo.toml`, so the root shows exactly one project's,
  and which one is what `.rwv-active` (a workweave's `.rwv-workweave`) answers. Since `--project X`
  scopes a verb to a project without selecting it, a repair for a project the weave root does not
  present surfaces that project's per-project names and leaves every shared name where it is.
  Not writing the pointer is not sufficient: moving the files the pointer governs performs the
  switch and hides it, which is how a `--fix` scoped to a non-active project once re-pointed seven
  shared root names out from under a concurrent workweave. The check is symmetric — it expects only
  per-project names for a project the root does not present, and for the project it does present
  it flags any shared name resolving into another project, including names no enabled integration
  of the presented project declares. Without that last part a stomp survives its own repair: the
  presented project cannot reclaim a name nothing it declares can reach.

See [sync-semantics](./sync-semantics.md) for how the project-repo commit structure interacts with workweave syncing.

**Nothing is authored in a member checkout.** rwv writes no managed file, region, link or exclude
entry in a member's working tree. An integration's ownership lives in the project directory and its
surfacing at the weave or workweave root. A tool an install hook runs (`npm install`, `uv sync`,
`cargo fetch`) writes where that tool writes, which can be inside a member, such as an unhoisted
`node_modules`; that is the ecosystem tool's behavior, not rwv authoring.

## Axis 2 — Content ownership

Who authors the bytes of the file in the project repo? Every integration declares one of three
positions:

| Content ownership | Meaning | Integrations |
|---|---|---|
| **Fully rwv-owned** | rwv owns the entire artifact; whole-write and whole-delete are safe; file is gitignore-eligible | gita CSVs; ecosystem lockfiles |
| **Hybrid** | a sentinel marker proves ownership; rwv writes only *managed keys*; format-aware parse preserves all foreign content byte-for-semantics; deactivate strips managed keys and deletes the file only if nothing user-authored remains | cargo, uv, pnpm, go-work, npm, vscode |
| **Fully user-owned** | rwv authors no content bytes; it only surfaces the user's file via Axis 1 | static-files |

**static-files is not a third regime.** It is the empty-managed-set corner of hybrid: an
integration whose managed key set is empty. It rides 100% on the universal surfacing substrate.
The destruction risk for it is an Axis-1 surfacing-ownership collision, not content
loss.

## The hybrid-merge contract

For any integration in the hybrid position, the following invariants hold. They are extracted
from the npm and vscode integrations and apply uniformly across all six hybrid integrations.

### 1. Ownership is proven by an explicit marker

A single, position-independent sentinel establishes ownership before any mutation:

- **JSON:** `x-repoweave` key (`{"managed": true, "keys": [...]}`)
- **vscode:** `rwv.generated` key (kept from the existing precedent; value records managed keys)
- **TOML:** key decoration — `# managed by rwv` on the managed key (e.g. on `[tool.uv.workspace].members`)
- **YAML / go.work:** a `# managed by repoweave` comment line above the managed block

Name-squatting real semantic fields (e.g. `"name"` in `package.json`) is rejected as the
ownership marker. A sentinel key keeps "what is this file called" and "who manages this file"
separate.

### 2. Managed keys only

Only the declared managed keys are written or stripped. A managed key may name a sub-path —
a sub-array inside a map, a sub-table — not only a top-level key. rwv owns keys *within* a
managed map, never the whole map (unless the map itself is a managed key).

Examples: npm owns `workspaces.packages` inside an object-form `workspaces`; vscode owns
specific keys within `settings.files.exclude`; uv owns `[tool.uv.workspace]` inside
`pyproject.toml`.

### 3. All other content survives byte-for-semantics

Foreign content — `[profile.*]`, `catalog:`, `overrides:`, `replace (…)`, `[tool.ruff.*]`,
user-added `files.exclude` keys, `extensions`/`launch`/`tasks` blocks — is never touched.
Format-preserving editors keep comments and key ordering where the format allows; serde round-trips
normalize whitespace but preserve keys and order.

### 4. Activation reads (or starts empty), merges, writes

- File absent: start from an empty document.
- File present and well-formed: parse, merge managed keys and marker, write.
- File present and **malformed**: bail loudly, naming the file. Do not silently overwrite
  or zero a file rwv does not fully own.

This makes activation idempotent: re-activating over an already-activated file produces the
same result as the first activation.

A member set that has emptied — the integration detects no relevant repo, so it has no managed
keys to write — is the degenerate case of the same rule, not an exemption from it. activation
strips its region there, by the invariant #5 states. Skipping the file instead would make the
region a function of the membership *history*: a project that never had a Rust member and one
that lost its last are the same manifest, and must reach the same file.

### 5. Deactivation strips, it does not delete

Gate on the marker. Strip exactly the managed keys. Prune now-empty parent tables. **Delete the
file only when nothing user-authored remains.** Otherwise rewrite the stripped document without
the marker — leaving it as a hand-owned file the user can edit freely.

So deactivation cannot destroy user content, whichever integration owns the file.

### 6. Lockfiles are fully owned

Ecosystem lockfiles (`package-lock.json`, `Cargo.lock`, `uv.lock`, `pnpm-lock.yaml`) are fully
rwv-owned artifacts: deactivate removes them, gated on the same ownership marker that guards the
workspace config file.

## The marker as generate-vs-verify switch

The marker does double duty as an ownership signal and a **generate-vs-verify switch** — the
same mechanism for all six hybrid integrations:

- **Marker present, or managed key absent:** rwv *owns* the key and *authors* it on the authoring verbs.
  Managed key absent → rwv creates the key and the marker; manages from that point forward.
- **Managed key present but unmarked:** the user took the pen (e.g. replaced rwv's list with a
  native glob `members = ["github/*/*"]`). rwv *does not author* the key; it only
  **verifies and warns** on drift. This is the same as the merge model's "never touch unmarked
  content" applied at whole-key granularity.

A marked region says who writes it, not that `rwv` may write over anything found there. A region
that is neither as `rwv` last wrote it, nor as it is committed, nor as `rwv` would write it now holds
a change of the operator's. `rwv` leaves that region, names the line and the members that are missing
because of it, and goes on with every other file. The committed file still gets `rwv`'s region, made
from the committed `rwv.toml`. A region whose marker the operator wrote over content `rwv` never
wrote is handed over by that marker: what stood there is kept as a restore point, then written.

This makes generate-merge vs check-and-warn an emergent **per-file property**, not a
per-integration mode. There is no per-project config for this — the marker state in the file is
the switch.

## The trigger model

The hybrid-merge contract governs *how* rwv authors managed keys. A separate, orthogonal question
is *when* it authors them. In brief:

| Verbs | Action on managed region |
|---|---|
| `rwv member add`, `rwv member remove`, `rwv update --remote`, `rwv member set-role` (the authoring verbs) | Regenerate and commit the regenerated files in the same commit as the `rwv.toml`/`rwv.lock` change (`rwv update --remote` commits them with the lock under `--commit`) |
| `init <name>` | Author the files the new project's empty manifest implies, before activating it |
| `lock --commit` | Where a region on disk is not the committed one, regenerate it and commit it with the lock; it runs no ecosystem tool and commits no ecosystem lockfile |
| `activate`, `materialize`, `clone`, `update`, workweave-create, `lock` without `--commit` | Surface (symlink, always) + verify-and-warn; never rewrite integration workspace files to pick up `rwv.toml` changes (`materialize` also runs install hooks, strips what a disabled integration authored and commits the strip, and settles drifted attested generated files via `--regenerate-drifted` / `--adopt-drifted`) |
| `rwv doctor` / `rwv doctor --fix` | Report Axis-2 content drift **and** Axis-1 surfacing gaps; `--fix` regenerates content, commits what it rewrote (one commit per project repo naming the findings; a file also holding the operator's edits is left uncommitted and named), and re-surfaces symlinks |

rwv writes the regenerated files into the project directory, and an authoring verb commits them with the manifest change it made, leaving every other uncommitted edit where it is. An ecosystem lockfile goes into that commit where the verb ran the tool in the same run, the file stood before as committed or as `rwv` last wrote it, and the region the tool read is the committed one; otherwise it stays uncommitted and is named. `rwv integration set` and `set-enabled` and the member setters (`set-role`, `set-recurse-submodules`) do the same. `rwv integration set-enabled <name> false` strips what the integration authored in the commit that sets the key, and `rwv materialize` commits the strip it makes after a hand edit of `rwv.toml`, leaving a file that also held other uncommitted edits for the operator's commit. `rwv doctor --fix` commits what its regeneration rewrote, one commit per project repo naming the findings it repaired; a rewritten file that also held edits of the operator's keeps the rewrite uncommitted, and `doctor --fix` says so. [The CLI reference](../../reference/cli.md#verbs-that-commit-the-project-repo) lists every verb that commits the project repo. A file whose content depends on the host or on where the weave sits — gita's `repos.csv`, cargo-workspace's wrapper config — is generated per weave and never committed. An authoring verb
also **withholds** regeneration when a repo the manifest declares active has no directory on disk —
authoring from a partial member set would drop the absent repos from every managed file. The
manifest change still lands; `rwv update` then `rwv doctor --fix` regenerates once the member set is
whole.

`activate` creates the symlink unconditionally (Axis-1 surfacing). It never authors the committed
file. The committed file is always consistent with committed `rwv.toml` + `rwv.lock` by
construction, because regeneration is tied to the authoring verb that changed them.

### Install hooks at the verbs that do not author: lockfiles may be rewritten

"Never author" is a claim about the **authoring path** — the managed regions and rwv-computed
artifacts that the authoring verbs regenerate. It is not a claim that a verb off that path leaves
every byte on disk untouched. The verbs that run activation (`activate`, `materialize`, `init`,
workweave-create, a `clone` that activates a project, and an `update` selecting the
weave's only project — but not `lock`, which runs no activation) still fire the integration **install hooks** unless the verb's `--no-materialize`
skips them, and the ecosystem tools those hooks invoke rewrite the lockfiles they own:
`Cargo.lock`, `package-lock.json`, `pnpm-lock.yaml`, `uv.lock`.

This holds at `clone` even when the cloned project repo **commits** its lock. A generated lock is
fully rwv-owned derived state with no user author (§"Lockfiles are fully owned",
[lock-as-derived](./lock-as-derived.md)); committing one does not transfer the pen, so a clone
regenerating it is a refresh of derived state, not re-authoring of committed content. (A refresh
is not a re-resolve: an existing `Cargo.lock` is materialized with `cargo fetch`, which honors
the versions it already records. Where no lock exists, `rwv` seeds one from the members' own
`Cargo.lock` files and fetches onto it, so the first resolve keeps the versions the members pin;
`cargo generate-lockfile`, which picks the latest compatible version of every package, runs only
where no member has a lock either.) The clone-time no-clobber guarantee is
exactly the authoring-path guarantee: managed regions, rwv-computed generated artifacts (a
`.code-workspace`, gita CSVs — written only by an authoring verb), and static-files entries
(surfaced, never written) all survive a clone byte-for-byte.

The license is keyed on **ownership**, not on `generated_files()` membership: static-files entries
ride `generated_files()` for Axis-1 surfacing while remaining fully user-owned, and no verb,
authoring or not, may write them. Conversely `go.work.sum` is hook-owned in principle, but
go-work has no install hook, so no verb's hooks rewrite it.

A license to rewrite is not an obligation to. A hook whose inputs are not on disk yet **defers**
rather than failing: a `clone` whose members did not all arrive leaves a manifest that
names members whose paths do not exist, and cargo cannot resolve a lockfile
against them. The cargo hook detects that before shelling out, skips the generation, and names the
absent members plus the commands that resolve them (`rwv update`, then `rwv activate`) — the clone
completes, and the lock first appears at the activation that follows the members arriving. Nothing
is lost by deferring, because membership change is the lockfile-refresh trigger in the first place.
The deferral is scoped to inputs that are **absent**: a member that is on disk but whose manifest
is broken is a genuine hook failure and still bails.

## Per-key ownership modes

Within a hybrid document, each managed key path (addressed as a sequence of path segments so
keys containing literal dots, like VS Code's `["settings", "files.exclude"]`, remain unambiguous)
is in one of three modes:

- **Authored:** `rwv` writes the key on every authoring verb and strips it on deactivation.
- **Seeded:** `rwv` seeds the key only when it is absent (for example, Cargo's
  `workspace.resolver = "2"`) and never overwrites or strips it afterwards. Once seeded, the value
  is the operator's to adjust; a modified seeded value is clean, not drift.
- **User-held (deferred):** When an authored key already exists on disk without `rwv`'s ownership
  marker, `rwv` defers rather than overwriting it and emits a `USER-HELD` warning so the operator
  knows `rwv` is verifying rather than authoring that key.

On deactivation, co-requisite generated artifacts (such as ecosystem lockfiles) are removed only
when `rwv` actually owned the workspace config. Attesting a fully-owned generated
file (rule 6, tracked in `.rwv-owned-digests`) is a separate mechanism; see
[lock-as-derived](./lock-as-derived.md).

## Related concepts

- [weave-root](./weave-root.md) — why the root the symlinks land in is not a repo, and why
  jurisdiction over root links is rwv's while authorship stays with the files.
- [sync-semantics](./sync-semantics.md) — how project-repo commits and workweave syncing interact with the files
  hybrid integrations write.
- [lock-as-derived](./lock-as-derived.md) — why lockfiles are fully owned, not hybrid.
