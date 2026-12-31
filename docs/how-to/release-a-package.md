# Release a package

Snapshot every member repository's 40-character commit SHA into `rwv.lock`, publish the cross-repo state, and tag any packages that publish to external registries:

```bash
rwv lock --commit
rwv push
```

`rwv.lock` records the exact 40-character commit SHA of every member repository unconditionally. For internal-only repositories that do not publish to an external package registry, committing `rwv.lock` (and tagging `projects/<project>/` if you cut release tags at the project level) is the entire release. Any machine or CI job reproduces that exact source tree with:

```bash
rwv clone github/chatly/web-app
```

The exit status is the reproducibility check: `0` means every member repository sits at the commit `rwv.lock` pins, and `3` means a member is unpinned (the lock has no entry for it) its pinned commit is unreachable, or it could not be cloned. `rwv clone` lists each such member and, where it can, clones it at the tip of its declared branch, so a CI job that fails on a non-zero status rejects a lock that does not reproduce the tree.

## Publish to external registries

During development, workspace integrations resolve cross-repo imports to local checkouts without version bumps or registry publishes. When a member repository is published externally (crates.io, npm, PyPI, Go module proxy), tag and publish in dependency order after locking.

A version bump usually also changes the ecosystem lockfile in `projects/<project>/` (`Cargo.lock`, `package-lock.json`, `uv.lock`). `rwv lock --commit` commits `rwv.lock`, a changed `rwv.toml` and `rwv`'s own part of files like `Cargo.toml`; it runs no ecosystem tool, so a lockfile with uncommitted changes stays out of the commit and is named, as any other file there is. Where it commits a new part of `Cargo.toml` beside an older `Cargo.lock`, it says that a build with `--locked` can fail, and prints the lines that make a new one and commit it. To record the lock and the ecosystem lockfile in one commit, write the lock with `rwv lock` and commit both files with git, as the npm recipe below does.

### Cargo (crates.io)

```bash
cd github/chatly/protocol
cargo publish                          # publishes the version in Cargo.toml
git tag v1.1.0 && git push origin v1.1.0
```

`cargo check` at the weave root catches version-constraint mismatches across workspace members before publish.

### Go (module proxy)

```bash
cd github/chatly/protocol
git tag v1.1.0 && git push origin v1.1.0
# consumers: go get github.com/chatly/protocol@v1.1.0
```

### npm

```bash
cd github/chatly/web
npm version 1.1.0                      # bumps package.json, commits and tags it, updates package-lock.json
npm publish
cd ../../..
rwv lock
git -C projects/web-app commit -am "Release web 1.1.0"   # rwv.lock and package-lock.json
rwv push && git -C github/chatly/web push origin v1.1.0
```

### Python (PyPI)

```bash
cd github/chatly/ml-service
# bump version in pyproject.toml and commit
git tag v1.1.0 && git push origin v1.1.0
uv build && uv publish
cd ../../..
rwv lock --commit
```

Note that `uv`'s `[tool.uv.sources]` `workspace = true` overrides version constraints inside the weave; test the published wheel in a clean environment to verify external version ranges.

## Compatible vs. breaking version bumps

- **Compatible bump (`protocol` `1.0.0` → `1.1.0`, `server` requires `^1.0`):** Bump `protocol`, commit, and tag `v1.1.0`. Then record the new commit SHA in `rwv.lock` and commit it with the updated ecosystem lockfile (`Cargo.lock`, `package-lock.json`, `uv.lock`): `rwv lock`, then `git -C projects/<project> commit -am "Release protocol 1.1.0"`.
- **Breaking bump (`protocol` `2.0.0`, `server` requires `^1.0`):**
  1. Update `protocol` to `2.0.0` and `server`'s dependency constraint to `^2.0`, and commit both.
  2. Run `rwv lock` to snapshot both repositories' commit SHAs into `rwv.lock`, and commit it with the ecosystem lockfile as above.
  3. Tag and publish `protocol` `v2.0.0` first, then `server`.

## Include the commit SHA in binary versions

Embedding the git revision as semver build metadata (`2.1.0+7a3b2c1`) makes it immediately clear which commit a deployed binary was built from:

- **Cargo / npm:** Both `Cargo.toml` and `package.json` accept `+` build metadata in `version`.
- **Python:** PEP 440 supports `+local` version identifiers.
- **Go:** `runtime/debug.BuildInfo` embeds VCS revision metadata automatically during `go build`.

## Related

- [Lock as derived](../explanation/joints/lock-as-derived.md) — why `rwv.lock` records exact commit SHAs derived from member checkouts
- [File formats reference](../reference/formats.md) — `rwv.lock` schema
- [Monorepo lens](../explanation/lenses/monorepo.md) — developing across repositories without intermediate registry publishes
