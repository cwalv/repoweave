# Build non-Bazel repos with Bazel as one monorepo

Build member repos that carry no Bazel files from the weave root, with one `bazel` invocation, as if they were a monorepo, without modifying them. For each member you write a small overlay module in the project repo; a committed symlink inside it reads the member's files, and every workweave reaches its own member through the same link text. rwv has no Bazel integration; the recipe uses `static-files` and what git and Bazel do by themselves.

Requires Bazel 8.0.0 or newer (see [Limits](#limits)). The example project is `edge`, with `github/madler/zlib` as a member.

```bash
rwv member add github/madler/zlib
mkdir -p projects/edge/overlays/zlib
# write the three files below, then:
ln -s ../../../../github/madler/zlib projects/edge/overlays/zlib/_
git -C projects/edge add overlays MODULE.bazel .bazelrc
git -C projects/edge commit -m "Bazel overlays"
rwv integration set-enabled static-files true
rwv integration set static-files files '["MODULE.bazel", ".bazelrc"]'
bazel build @zlib//...
```

The files, all in the project repo:

```python
# projects/edge/overlays/zlib/MODULE.bazel
module(name = "zlib", version = "1.3.1", bazel_compatibility = [">=8.0.0"])
bazel_dep(name = "rules_cc", version = "0.2.20")
```

```python
# projects/edge/overlays/zlib/BUILD.bazel
load("@rules_cc//cc:defs.bzl", "cc_library")

cc_library(
    name = "zlib",
    srcs = glob(["_/*.c", "_/*.h"], exclude = ["_/zlib.h", "_/zconf.h"]),
    hdrs = ["_/zlib.h", "_/zconf.h"],
    includes = ["_"],
    local_defines = ["HAVE_UNISTD_H"],
    visibility = ["//visibility:public"],
)
```

```python
# projects/edge/MODULE.bazel
module(name = "edge", version = "0.0.0")

bazel_dep(name = "zlib", version = "1.3.1")
local_path_override(module_name = "zlib", path = "projects/edge/overlays/zlib")
```

```
# projects/edge/.bazelrc
common --symlink_prefix=.bazel-
```

`MODULE.bazel` and `.bazelrc` must exist in `projects/edge/` before `static-files` lists them. Once listed, the weave root holds `MODULE.bazel -> projects/edge/MODULE.bazel` and `.bazelrc -> projects/edge/.bazelrc`, and every new workweave gets both. Add one overlay directory, one `bazel_dep` and `local_path_override` pair, and one link per further member.

## How it fits together

- **The overlay** is a Bazel module that lives in the project repo, not in the member. Its `MODULE.bazel` names it and states `bazel_compatibility = [">=8.0.0"]`, so an older Bazel stops with a message naming the module.
- **The link `_`** points from the overlay directory to the member, relative: `../../../../github/<owner>/<repo>` from `projects/<project>/overlays/<name>/`. It is committed, so the link text is identical in the primary, in every workweave and in a fresh `rwv clone`, and each checkout's link reaches that checkout's own member. Your edits in a workweave's member are what that workweave's build sees; the primary's build sees only the primary's.
- **BUILD files read member files as `_/<path>`** and only from the overlay's root package, so a member's relative includes (`#include "../include/x.h"`) resolve as they do in the member. Subpackages of the overlay take member files by label, through a `filegroup` the root package exposes. A header the build generates is a root `genrule` whose `outs` sit where the sources include it from (`outs = ["_/src/config.h"]`, with `includes = ["_/src"]`). Nothing is written in a member.
- **The root `MODULE.bazel`** makes the project the root module and points each `bazel_dep` at its overlay with `local_path_override`.
- **`.bazelrc`** moves Bazel's convenience links (`bazel-<name>` and the output links beside it) to dot names, so the weave root lists the members and the project's surfaced files rather than Bazel's output tree, and tools that skip dot-entries pass over it.

For writing the BUILD files themselves, see the Bazel documentation on [BUILD files](https://bazel.build/concepts/build-files), [modules](https://bazel.build/external/module) and the [C++ rules](https://bazel.build/reference/be/c-cpp). rwv adds nothing there.

## Build

Run Bazel from the weave root, or from a workweave root, and name modules by pattern:

```bash
bazel build @zlib//...
bazel run @zlib//:example   # once the overlay defines a cc_binary named example
```

Edits, new files, renames and deletions in a member are in the next build on a running server, with or without `--watchfs`.

`rwv status` and `rwv doctor` say nothing about the overlay links or the surfaced `MODULE.bazel`; they are ordinary tracked files and links.

## MODULE.bazel.lock

Bazel writes `MODULE.bazel.lock` as a real file at each weave root and rewrites it in place whenever the registry content it records changes. It is not in the project repo, and each workweave builds its own, which a retire has to be told to remove (see [Retire a workweave that has built](#retire-a-workweave-that-has-built)). Two checkouts' locks differ only in how much each has built, never in a value, so per-checkout locks are fine for building.

A committed lock is what lets `bazel build --lockfile_mode=error` work as a CI check in a clean clone or a workweave. Without one, that build fails with exit status 48 (`Missing checksum for registry file ... not permitted with --lockfile_mode=error`) until a default-mode build has written a lock. To commit it, move the lock the first build wrote into the project directory, then surface it:

```bash
bazel build @zlib//...
mv MODULE.bazel.lock projects/edge/
git -C projects/edge add MODULE.bazel.lock
git -C projects/edge commit -m "Commit the lockfile"
rwv integration set static-files files '["MODULE.bazel", ".bazelrc", "MODULE.bazel.lock"]'
```

The root entry is then a link, and Bazel writes through it: after a dependency change the project's copy is the file that changes, to commit with the change. A build with `--lockfile_mode=error` passes in the primary, a clean clone and a workweave while the lock matches the module graph, and exits 48 naming `bazel mod deps --lockfile_mode=update` when it does not. This holds for Bazel 8.0.0 and 9.3.3.

Declaring the lock in `files` before it exists in the project directory is reported, not silent: `rwv integration set` warns that the file is missing, `rwv doctor` reports `config-rejected`, and once Bazel has written a real file at the weave root it also reports `surfacing` and leaves that file alone. Move the file into the project directory and run `rwv doctor --fix`.

To keep no lock, add `common --lockfile_mode=off` to the `.bazelrc`.

## Retire a workweave that has built

A build leaves `MODULE.bazel.lock` and the `.bazel-*` links at the workweave's root. rwv did not make them, so `rwv land --retire` lands the work and then stops with `unrecognized-root-entries`, naming each entry; nothing in the workweave is removed. Stop the workweave's Bazel server and finish the retire from its root:

```bash
bazel shutdown
rwv land --continue --discard-unrecognized
```

The retire removes the `.bazel-*` links, not what they reach: Bazel's output tree is left as it was. The overlay's `_` in a workweave reaches that workweave's own member, which the retire removes as it removes every checkout of a workweave whose work has landed; the member in the weave root and in every other workweave is untouched.

To retire without the flag, declare the names every workweave shares, once, from the weave root:

```bash
rwv workweave set-disposable MODULE.bazel.lock .bazel-bin .bazel-out .bazel-testlogs
```

The list holds exact paths, not patterns. The link to Bazel's execution root is named after the checkout's directory (`.bazel-edge--feature` in workweave `feature`), so the retire still stops on that one: delete it and run `rwv land --continue`, or finish with `--discard-unrecognized` as above.

## Members that already use Bazel

A member with its own `MODULE.bazel` needs no overlay and no link. Wire it straight at the member with two lines in the project's root `MODULE.bazel`, the name and version its own `module()` states:

```python
bazel_dep(name = "bzlib", version = "0.1.0")
local_path_override(module_name = "bzlib", path = "github/acme/bzlib")
```

Overlays and other members can depend on it, and it can depend on overlaid modules; each workweave resolves the relative path to its own copy, so edits to it, to the modules it consumes and to the overlays that consume it are all in the next build, and neither weave sees the other's. Add the `bazel_dep` of the member to the overlay that consumes it (`bazel_dep(name = "bzlib", version = "0.1.0")` in that overlay's `MODULE.bazel`) and build `@bzlib//...` or the overlay's targets.

Bazel reads a module's own `.bazelrc` and its `local_path_override`, `archive_override` and similar lines only when that module is the root. Consumed from the weave, the member's are ignored: a flag the member's `.bazelrc` sets is not set, and an override it declares does not apply. Restate what the weave needs in the project's root `MODULE.bazel` and `.bazelrc`.

Every module of the weave needs its own `local_path_override` in the root `MODULE.bazel`. A `bazel_dep` without one builds the registry's copy of that module, with no message, and ignores your edits to the member.

## Limits

- **Bazel 8.0.0 or newer.** The version also makes an empty glob an error, so a member missing from disk or a dangling `_` fails loudly instead of building nothing. A member that is absent is also reported by `rwv doctor` as `dangling-reference`.
- **A `bazel_dep` without its `local_path_override`** in the root `MODULE.bazel` resolves from the registry: the build succeeds and uses the registry's copy, not your member. `rwv doctor` does not report it.
- **Module patterns only.** `bazel build //...` from the weave root fails: the overlay BUILD files load as packages of the root module. Build `@<module>//...`.
- **A file named `BUILD` or `BUILD.bazel` inside a member** makes that directory a package of the overlay module and silently removes it from the root package's globs. The library can build without those files, and the failure shows up later as a link error that does not name the file. The overlay cannot read that directory; the file has to be renamed upstream or in a fork. rwv does not report it.
- **A `.bazelignore` over a path Bazel reads** (such as `github`) makes builds with `--watchfs` miss every change under it until `bazel shutdown`, with no message. Leave the member directories out of `.bazelignore`, or do not use `--watchfs`. rwv does not report it.
- **A member whose path changes or that is removed** leaves a dangling link and a stale `local_path_override` in the project repo; update or remove the overlay, its link and its lines in the root `MODULE.bazel` and commit.
- **Windows** needs `core.symlinks` and Developer Mode, as rwv's own surfacing does; without them git writes the link as a text file and the overlay reads nothing.
- **Not covered:** a hermetic build of an edited member (the build is the checkout), and patching member files (commit the patch in a fork).

## Related

- [Add an integration](./add-an-integration.md#surface-static-files-at-the-weave-root) — enabling `static-files` and listing files
- [Static files integration reference](../reference/integrations/static-files.md) — entry forms, diagnostics, deactivation
- [Create a feature workweave](./create-feature-workweave.md) — one build per workweave
- [Bring workweave work home](./bring-workweave-work-home.md) — `rwv land --retire`
