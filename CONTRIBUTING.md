# Contributing

**Want a new verb?** Write a plugin: an executable named `rwv-<verb>` on `$PATH`
becomes `rwv <verb>`, with the resolved workspace context (paths, project) handed
to it automatically. No PR or maintainer review required — see
[Write a plugin](docs/how-to/write-a-plugin.md) and the
[plugin protocol reference](docs/reference/plugin-protocol.md).

**Everything else** — bugs, design questions, or functionality that belongs in
core — open an issue at https://github.com/cwalv/repoweave/issues. An issue is
the fast path, not a step toward a PR: a quickly addressed issue is often as
good as a merged PR, sometimes better. Open an issue before sending a pull
request; unsolicited PRs are redirected to issues for discussion first.

**Installing from a checkout?** Run `RWV_DESCRIBE=on cargo install --path .`:
the repository's `.cargo/config.toml` turns it off, so that a commit does not
rebuild the whole crate, and without it `rwv --version` names no commit.
