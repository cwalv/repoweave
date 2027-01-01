# Member population

> **Implementation, not interface.** Nothing in this document is a stable
> surface: the structures described here may change without notice, and
> operating on them directly — with shell tools, file edits, or git commands
> against rwv-managed state — is not supported. Operations on or between
> workweaves go through rwv verbs. If you need an operation no verb provides,
> that is a UX gap: file it rather than working around it at the file level.

**Audience:** someone changing how a member's tracked files reach a workspace —
the placement seam (`CheckoutFiles::Placed` and `Placer`), the sharing engine in `src/share.rs`, the
settle chokepoint in `src/settle.rs`, role changes, or the migration from the
old symlink shape. It describes what is built. Symbol names are checked against
the tree at time of writing; nothing is cited by line number.

## 1. One member shape

Every member of a workweave, whatever its `role`, is a worktree of the
canonical clone: an `owned` or `fork` member on the workweave's ephemeral
branch, a `dependency` or `reference` member detached at the revision the
workweave's lock pins. In the primary, a member is the canonical clone itself.
There is no second shape. A symlink at a member
slot is not a member checkout of any kind, and is left and named (§8).
`rwv workweave create --worktree-references`, which once asked for
a worktree where the default was a symlink, exits 2 saying every member is now
a worktree.

The symlink shape went because it broke the first rule of §2: it changed
behavior, not just cost. A symlinked member read the live canonical clone rather
than the revision the workweave's lock pins, so an update in the primary changed every
workweave's copy under it; a write through the link landed in the primary; its
absolute target stranded every workweave when the weave moved; it needed privilege on
Windows; and every verb that walks members had to branch on which shape it was
looking at. The disk it saved is what §4's placement modes save instead, on
filesystems that support them.

`rwv workweave create` has its checkouts, the project's among them, made by the
writer, all of them or none: `src/workweave/create.rs` plans them, and
`src/writer/linked.rs` lays each beside its place and moves it there. One checkout
by itself is born on a branch in `birth_ephemeral_worktree` in `src/workweave.rs`,
reached from `materialize_member` (which `update`, `add`, `sync`, `land` and `doctor --fix` use to give a workweave a
member it lacks). Its `WorktreeFiles` argument says where the tracked files
come from: `Shared` for members, placed as §4 describes; `Written` for the
project repo, which the VCS checks out itself. A detached member goes through
`create_detached_populated` in `src/share.rs`, which places files the same way
and takes no branch.

## 2. Two rules

**A mode changes how much disk a member costs, never how it behaves.** Every
placement mode in §4 ends in the same bytes, the same executable bit, and the
same recorded state as the backend's own checkout. A behavior difference
between modes is a bug.

**A `reference` member's tracked regular files have no write bits, in every
workspace, the primary included, in every mode.** The role says "no local
changes"; the permissions make it true on disk, and they are what makes sharing
one file between workspaces safe. Precisely:

- only tracked regular files are touched;
- a tracked symlink is never chmod'ed, because chmod follows the link and would
  change its target, possibly outside the repository;
- directories keep their write bits, so the VCS can still replace a file during
  an update, and untracked files (build output, editor swap files) can still be
  created in a reference tree;
- on Windows, "no write bits" is the read-only attribute.

Every other member's tracked files are writable by their owner.

## 3. The placement seam

Placement goes through three seam entries:

- `LinkedCheckouts::create_checkout` with `CheckoutFiles::Placed(&mut dyn
  Placer)`;
- `CheckoutOps::tracked`;
- `CheckoutOps::place`.

There is also one field, `Identity::updates_replace_files`. The backend owns
the order of the steps and the verification. Core owns the `Placer`, which
moves files and never reads the VCS. Git is the first backend, not the
definition: each step is one a repository can be asked without naming git's
mechanism.

1. **`create_checkout` with `CheckoutFiles::Placed`**: the same birth and branch
   handling, with the files placed inside the create's bracket, under its
   marker. The steps, each with its pause point:
   1. Register the checkout with no file written. Git: `worktree add
      --no-checkout`, then `read-tree HEAD`, so the index holds the revision
      before any file exists, and attributes are read from it (`check-attr
      --cached`) (`create-added`).
   2. Read every tracked file the checkout records.
   3. Hand the placer those that carry an identity (`Placer::plan`), then ask
      it for each path in turn (`Placer::place`) (`create-placing`, after the
      first placed path).
   4. Write every missing file and run the hook the VCS's own checkout runs
      (`create-filled`).
   5. Verify each placed path byte-exact. Any path that does not hold the
      record is kept first, in one backup, and then written again
      (`create-verified`).
   6. Unmark.

   `Born::placed` reports the paths placed and kept, how many files the
   backend wrote, and the backup, if any.
2. **What a checkout writes** (`CheckoutOps::tracked`, the backend's
   `tracked_in`): every tracked file, as `TrackedFile { path, kind }`.
   - `TrackedFileKind` is `File { executable, identity }`, `Symlink` or
     `NestedRepository`, so only a regular file can carry an identity.
   - A `ContentIdentity` is opaque. Two equal identities from workspaces of one
     repository check out to equal bytes; unequal ones promise nothing. A file
     without one is never placed from elsewhere.

   Git gives an identity only where its checkout writes the blob's bytes
   unchanged: no `filter` (LFS included), no `ident`, no
   `working-tree-encoding`, and no conversion to CRLF. The identity is the blob
   plus every input to that decision — the `text`, `eol`, `crlf`, `ident`,
   `filter` and `working-tree-encoding` attributes and `core.autocrlf` /
   `core.eol` — so two contexts that would write different bytes never share
   an identity. The verbatim test (`checks_out_verbatim` in `src/git.rs`)
   mirrors git's own end-of-line decision and answers `false` for any value it
   does not recognize. A matrix test runs git's own `checkout-index` over each
   conversion attribute under every `core.autocrlf` and `core.eol` setting, and
   fails if a file carrying an identity comes out changed. Where text checks
   out with CRLF (Windows with `core.autocrlf=true`), most text files carry no
   identity: that costs disk, never correctness.
3. **Which files hold the record** (the `Holding` the backend lends a placer,
   the backend's `holding`): of a list of paths, the files that hold exactly
   the bytes and the executable bit a checkout writes, right now. It is
   byte-exact, and it is the verifier: every placed file is checked with it,
   and a placer uses it to choose its sources.
   - Git hashes each candidate with `hash-object --no-filters` and compares the
     index's blob. That is exact because an identity exists only where the
     checkout is the blob's bytes.
   - A checkout view's edits cannot do this job. Git compares after normalizing
     line endings, so a CRLF file placed in a `text=auto` path reads as clean.
     And after `read-tree` the index records no size, so `update-index
     --refresh` falls through to that normalizing compare and records the
     wrong file as clean.
4. **Writing what is missing**: write every tracked file that is missing, leave
   every present one alone, and leave the workspace as the backend's own
   checkout would, hooks included.
   - Git runs `checkout-index -u` on exactly the missing paths, since
     `checkout-index -a` exits 1 for any file already present, so its status
     cannot tell a placed file from a failed write. Then it runs `update-index
     -q --refresh`, then the `post-checkout` hook with the arguments `worktree
     add` gives it (a null previous HEAD, the new HEAD, `1`), because
     `--no-checkout` skips that hook.
   - A failing hook is a refusal, `Why::HookRefused`, carrying what it said. Running a hook on request
     needs `git hook run` (git 2.36), which is below the floor.
5. **Writing again**: the repair. Git runs `checkout-index -f -u`, which
   unlinks and creates rather than writing into the existing file, read-only or
   not. What the path held is kept first, whoever wrote it: a checkout being
   created can still be written by something else.
6. **`CheckoutOps::place`**: re-sharing in an existing checkout. Of the named
   paths, those that hold the record are offered to the placer to replace
   whole. The placed ones are verified and repaired as in a create.
7. **`Identity::updates_replace_files`**: whether, on this platform, an update
   in one workspace changes neither the content nor the permissions of a file
   in another workspace that shares its storage. It gates the hardlink mode
   (§6).

**Recovery.** A create killed anywhere in its bracket leaves its marker.
`LinkedCheckouts::recover` (by way of `rwv doctor --fix`) finishes it by the
per-path rule:
- write every missing file;
- keep first, in one backup, the checkout's whole state wherever a file differs
  from the record (an operator's edit made after the kill, or a placed path a
  kill left unverified);
- then write each differing path again.

The create ends as its record, and nothing it held is lost.

## 4. Placing files

`src/share.rs` is VCS-neutral: its `SharePlacer` is the `Placer` above, and it moves files with
two filesystem primitives behind `FilePrimitives` (`reflink`, via the
`reflink-copy` crate's Linux `FICLONE`, macOS `clonefile` and Windows block
cloning; and `hardlink`), which a test replaces with a fake that can fail on
demand.

### Population

`create_worktree_populated` and `create_detached_populated` create the
workspace with `CheckoutFiles::Placed(SharePlacer)`. The backend lists what a
checkout writes, the placer places every file with an identity it can, and
the backend writes the rest, verifies every placed path, and writes again
(keeping first) every placed path that does not hold its content. **The
result is self-verifying:** a source that changes between the check and the
placement yields a repaired file, never a wrong one.

### Sources

Every other workspace of the same repository is a candidate, found through
the `StoreView`'s `checkouts`: the primary's checkout and every workweave's. They are tried
in order — workspaces already at the target revision, then the primary, then
the rest — and the walk stops once every wanted file is covered. A file is
taken from a source only if the backend's `Holding` reports the
source's copy as holding its recorded content and the source records the same
kind for it — identity and executable bit included, so a source whose
conversion settings would check the file out differently is never used.

### Modes and fallback

Per source, each mode the target allows is probed once — a sample file placed
into the destination and removed — before anything in the source is read, so a
mode the filesystem lacks costs one attempt rather than a hash of every source
file. Then, per file, in order:

| Mode | Placed for | Taken from |
|---|---|---|
| reflink | any role | any source holding the file |
| hardlink | a `reference` member, only where the backend declares `updates_replace_files` | a source that is a `reference` member where it lives (by its workweave's project manifest; in a primary, by every project listing it), and only a file with no write bits |
| written | everything not placed | the backend, inside the create |

An `Unsupported`, `CrossesDevices` or `InvalidInput` error says the mode cannot
work between these two places at all (`cannot_place_between`): that source is
not tried in that mode again. Any other error fails only that file, which moves
on to the next mode. A hardlinked name whose file turns out to have write bits
is removed again and counts as a failure. So a non-`reference` member never
shares a file's storage by hardlink with another workspace, and nothing that
can be written in place is ever given a second name. That is not a gap to
close: many editors save by truncating and rewriting the existing file, which
through a hardlink would rewrite every workspace's copy. A writable member gets
reflink or written, never hardlink.

**No configuration, no recorded mode.** Nothing records how a file was placed,
and nothing configures it: a later operation asks the backend again. Hardlink
sharing is visible on disk as a link count above one; reflink sharing is not,
and need not be, because a cloned file behaves exactly like a copy.

### Re-sharing after a move

A VCS writes every file an update replaces as a new, unshared file.
`settle_moved` (and `settle_workspace_moved`) take the revision a member moved
from, ask the store's `History::changed_paths` what the move rewrote, and pass those
paths to `reshare`, which calls `CheckoutOps::place`. A file is replaced only if it still holds its recorded
content, so a local change is never lost; the replacement is placed under a
staged name beside the file and renamed over it, then verified and repaired
like a placement. The revision a member moved from is the caller's:
`update --remote` records the old tip, `clone` and `update` read HEAD before
aligning, `sync` and `land` read each member's savepoint, and `abort` reads
each member's tip before it restores it.
The backend's index is not refreshed afterwards: git's next status re-hashes a
replaced file once and writes the result, and the content is the same.

### Reporting

`FilePlacement { reflinked, hardlinked, written }` says how a checkout's files
were placed; `written` counts every tracked entry the backend wrote, repairs
included. Text reports name the member on `workweave create`, `add`, `clone`,
`update`, `sync`, `land`, `abort` and `doctor --fix`.

Under `--json`, counts live only in placement records — `PlacementOutput`
(`src/placement.rs`), `{path, absolute_path, files}` — each naming the checkout
it describes, in `clone`, `update`, `sync` and `land`. The envelope carries
a `placements` array, empty rather than absent when nothing was placed.
Outcome records never carry counts, because a placement need
not be of the checkout an outcome names: `land` re-shares a repo in the workweave
and in the target, and `update` in a workweave creates its worktree while
its outcome names the canonical clone. Only the placement's own
`absolute_path` says which checkout it was.

## 5. Settle

`settle(vcs, member, role)` brings a member's tracked regular files to the
permissions its role asks for, and is the chokepoint every write site goes
through:

- `reference`: remove every write bit;
- any other role: restore the owner's write bit — but a file whose link count
  is above one is first replaced by a private copy (written beside it as
  `.<name>.rwv-unshare` and renamed over it). Write bits belong to the file,
  not the name, so restoring them in place would make every workspace sharing
  it writable. **Unshare before writable, always.**

A file already in the right state is left alone, so its ctime does not move.
Settle names files through `CheckoutOps::tracked`.

On Windows, stable Rust reads no link count, so settle cannot see that a file
is shared; nothing rwv makes is shared there only because no backend declares
the hardlink mode on Windows. A Windows declaration needs a link count first.

Every verb that writes or moves a member's files ends by settling it, in the
primary and in workweaves alike: `clone` and `update` (through `settle_moved`),
`add`, `workweave create` and every `materialize_member`, `sync` and `land`
(`settle_members` over every member after replay and after advancing the
target, then the alignment that ends each), `abort` after its restore, `rwv member set-role`, and
`doctor --fix`. In `sync`, `land` and `abort`, a member that cannot be
settled is named as a warning rather than failing the op, whose own work
stands. Doctor backstops it with the `member-permissions` finding — a
`reference` member with writable tracked files, or a member of another role
with read-only ones — whose `--fix` settles.

**The primary is not special.** Its reference checkouts are read-only and are a
source like any workweave's. A role is per project, and one canonical clone in the
primary can serve several projects, so its files hold one role for all of
them: `reference` only where every project listing it declares `reference`,
and otherwise the first other role a project declares. `Listing` in
`src/settle.rs` reads that from the manifests on disk and is the one statement
of the rule. Settle applies it to the role its caller declares
(`role_held`), so a verb run from any of those projects leaves the same
permissions; doctor's `member-permissions` checks the clone against it, so
every project scope agrees; and the hardlink mode takes a checkout as a
`reference` source only where it holds `reference`. A workweave checkout
serves its own project alone and holds that project's role. Where the projects
disagree, doctor reports `role-disagreement`, naming each project and its
role; a `reference` role is not enforced on a clone another project declares
otherwise.

## 6. Backend conformance and the per-platform declaration

The hardlink mode is safe only if **an update in one workspace changes neither
the content nor the permissions of a file in another workspace**: the backend
must replace a file rather than write into it, and must not change a shared
file's permissions while removing its own name for it.

`tests/vcs/shared_file_conformance_test.rs` proves it per platform. It hardlinks a
tracked file into two worktrees and runs, in one of them, each update rwv runs
on a member — a detached and a branch checkout, `reset --hard`, a fast-forward,
a rebase with nothing to replay, the working-tree refresh (a two-way
`read-tree` merge), and the backend's repair (`checkout-index -f -u`) — with the shared file writable and without
write bits. It also checks that population leaves every placed file as placed,
that equal identities check out to equal bytes across workspaces whose
`core.autocrlf` differs, and that a link or a chmod moves a file's ctime.

The git backend declares `updates_replace_files` on Linux only, where those
tests have been observed green. Two tests pin the declaration per platform, so
changing it is a deliberate edit. macOS stays undeclared until its CI leg
shows the conformance file green. On Windows the property is expected not to
hold: Git for Windows clears the read-only attribute before deleting a file,
and on NTFS that attribute belongs to the file, not the name, so one
workspace's update would make every other workspace's copy writable. The
Windows arm of the conformance tests asserts that expected failure, so a change
in git turns it red. A platform without the declaration has two modes: reflink
and written.

**ctime.** Linking a file, or removing its write bits, moves its inode's ctime,
which git's stat check reads, so every workspace sharing the file re-hashes it
once on its next status (on 20,002 files, 195 MiB: 667 ms instead of 9 ms),
after which git's refreshed index carries it. This is Unix only: Git for
Windows reads a file's creation time as its ctime. rwv accepts that cost and
sets no `core.trustctime`: the alternative is per-worktree git configuration
that would have to follow the role through settle, `rwv member set-role`, doctor and a
migration, plus a repository extension in every store that has a reference
member. If workweaves ever report status latency after workweave creation, it is added
as one change — a `Vcs` question settle sets on entering `reference` and
clears on leaving, plus a doctor finding.

## 7. Role changes

A role is a field of a workspace's `rwv.toml`. With one member shape, a role
change reshapes nothing; the only disk state that depends on the role is the
permissions of §2 and, for `reference`, eligibility to share by hardlink. A
role change is therefore settle applied to a member whose files no longer match
its role:

- **to `reference`:** remove write bits; files placed or re-shared from then
  on may be hardlinked, and files already on disk stay as they are;
- **from `reference`:** unshare every file with a link count above one, then
  restore write bits. Only settle ever makes a member's files writable, and it
  always unshares first, so no path that changes a role can make another
  workspace's copy writable.

`rwv member set-role <repo> <role>` (`src/member_settings.rs`) edits the role in this workspace's
`rwv.toml`, regenerates the integrations' generated files as `add` and `remove`
do — a role can move a member in or out of an ecosystem's build graph, since
`reference` members are excluded from it — and the edit and the regeneration
land together or not at all. It then settles the member for whichever role
`rwv.toml` holds afterwards, so a regeneration that put the edit back leaves the
files as they were. It refuses a change to `reference` while the member has
uncommitted changes to tracked files, and an unchanged role prints a message
and writes nothing.

A hand edit of `rwv.toml` stays valid: the next `sync` or `land` settles
every member for the role its manifest gives it, `abort` settles after
restoring an older manifest, and `doctor --fix` settles whatever
`member-permissions` reports. A role change made in a workweave is local until it
lands; other workspaces follow when they sync.

## 8. Repairing a member slot

A link at a member slot holds no checkout, and it is the operator's. `rwv doctor`
reports it as `workweave-drift` `link-in-place`, not as `standalone-in-workweave`: the
clone-topology scan skips a slot that is a link, which would otherwise read as the
canonical store. `stand_in` in `src/workweave.rs` is the one question every verb asks
of a slot: a link, a full clone and a checkout of another clone are left as they
are, and nothing is written behind them. `rwv update`, `rwv switch` and `rwv member add`
go on without that member and end with 3; `Aligner` refuses for a verb that has to move
it. An empty slot of a member the workweave's
`rwv.lock` does not pin has no finding.

`rwv member add` makes a checkout by its plan, together with the clone and the entry
(`Adding` in `src/add_remove.rs`). `materialize_member` comes before that plan only where
the clone still has a registration of the slot.

- **Relink.** `materialize_member` is also the repair for a member whose
  checkout is gone or whose worktree link dangles (`workweave-drift`
  `missing` and `dangling-link`, and `rwv update` in the workweave). It acts on
  what the canonical clone still holds: a registration of the slot is
  reattached (`RegistrationRepair::Reattach`, git's `worktree repair`), and
  where the slot is empty its files are written from the registration's index;
  else the workweave's branch is checked out where it stands
  (`birth_ephemeral_worktree`, or
  `RegistrationRepair::RegisterInPlace` for a slot that keeps its files); else the
  branch is created at the start revision. A
  `dependency` or `reference` member is relinked detached at the start revision
  and takes no branch. A
  registration of a removed slot that did not bring it back goes first, through
  `Records::let_go` in `src/gone_record.rs`. No branch is
  deleted or moved on any of these paths.
- **The record of a gone checkout.** `src/gone_record.rs` is the one way such a
  registration goes for its own sake. `Records::ask` puts the one change to
  `judge` and writes nothing. `Records::keep_and_drop` keeps what is staged there
  and each commit only the record holds as restore points, then drops it
  (`RegistrationRepair::DropGone`). A lock, a stopped operation, commits only a
  submodule of it has and a record that does not read hold it.
  `rwv workweave create` asks for every member and the project
  (`Records::refuse_held`) before its first write; the writer lets each go.
  `materialize_member`, `remake_project_checkout`, the repair of a
  `stale-checkout-registration` and `--forget-gone-workspace` ask and let go in one
  call. `rwv update` and `rwv member add` tell the refusal by its kind
  (`gone_record::stays`), leave the member and end with exit status 3. No question goes to a
  remote. In a clone several records can hold one commit, each kept by the
  other, so each is asked again right before it goes.
- **Existing checkouts.** A `reference` checkout made before read-only
  settling, in the primary or a workweave, is writable; `doctor` reports it as
  `member-permissions`, and `--fix` settles it.

The operator-facing entries for both tokens are in
`docs/reference/doctor-findings.md`; the refusal shares the finding's
`workweave-drift` entry.

## 9. Submodules

A member checkout records its submodules as nested repositories, which a
worktree does not carry: `git worktree add` leaves each submodule directory
empty. Every path that creates a member checkout, the writer's and
`materialize_member`, then calls `populate_submodules` in `src/share.rs`, unless the member's manifest entry says
`recurse-submodules = false` (`SubmoduleRecursion` in `src/manifest.rs`). `doctor --fix` calls
it too, for a member whose submodule directories are empty and whose recorded
commits are held locally (`uninitialized-submodule` / `fetched`).

**The data is local or it is not used.** A submodule is checked out only from
the copy of its repository the canonical store already holds. One whose
recorded commit is not there stays empty, and doctor reports it
(`uninitialized-submodule` / `unfetched`), from the primary for every
workweave and from a workweave for itself. Nothing in this path fetches.

**The network verbs fill the store.** `rwv member add`, `rwv clone` and
`rwv update` call `fetch_submodules` in `src/share.rs` on the canonical clone of
every member they clone or find present, unless its entry says
`recurse-submodules = false`. At each level, an empty submodule directory of the
canonical clone's own is checked out from upstream with everything nested in it
(`NestedCheckouts::create` with `NestedFrom::Upstream`; git: `submodule update --init
--recursive`) and settled for the member's role; then every commit the
canonical clone or any of its worktrees records that the store's copy lacks
is fetched into that copy (`NestedCheckouts::fetch`; git: `fetch`, then
`fetch origin <commit>`), which moves no checkout. Nested levels walk the
canonical clone's own checked-out submodules.

**git's own opt-out holds everywhere.** `NestedCheckouts::recorded` reports, per
submodule, whether the repository's config or `.gitmodules` says
`submodule.<name>.update = none` (`SubmoduleCheckout::Declined`). A declined
submodule is not fetched, not populated and not reported.

**Each checkout has a repository of its own, where git keeps it.** The
submodule's repository lives at the checkout's own `modules/<name>`, which for
a linked worktree is under that worktree's private git directory. Git's own
`git submodule update --init` uses the same location, so every later git
command in the member treats it natively, and removing the worktree removes
it. It is a local clone of the canonical store's `modules/<name>`, which hard
links the object files where the filesystem allows. That means no object data
is copied. It is safe against garbage collection in the canonical store: each
repository holds its own names for the objects, where a borrowed object store
would be corrupted by the canonical store pruning one.

A worktree *of* the canonical store's module repository was rejected. git keeps
`core.worktree` in that repository's shared config. An ordinary
`git submodule update` in either checkout rewrites the value to point at
itself, and the other then reads the wrong tree.
`extensions.worktreeConfig` does not prevent it: a `git submodule update` in
the canonical checkout writes `core.worktree` back into the shared config.

**A made checkout follows its member.** The alignment `update_members_for`
runs (`rwv update`, and the alignment of `sync`, `land` and `pull` once their
record is gone) calls `follow_submodules` in `src/share.rs` for each member
checkout of the workspace that recurses: `NestedCheckouts::follow` moves a
populated submodule, on no branch, clean by its own status and stopped in no
operation, standing on a commit another ref of its store holds, to the commit
its member records, where that leaves no commit without a name and overwrites no
ignored file (`checkout --no-overwrite-ignore`, git's own refusal). The commit is
fetched only from the copy under the canonical store, and the submodule's own
submodules are walked after. Anything else is left with a line saying where it
stands, why, and the backend's line that moves it, that puts its commits on a
branch, or that shows how the operation it is stopped in ends. One left is
judged `edits` `submodule behind` or `submodule at another commit` by `dirty`
in `src/uncommitted.rs`; what both say comes from `NestedCheckouts::standing`.

**The capability.** `StoreOps::nested()` hands out `NestedCheckouts`, `None`
for a backend that makes no nested checkouts. Its methods:

- `recorded`: every submodule a workspace records, with its name, path,
  recorded commit, and whether git declines it. A name that could leave
  `modules/` is omitted.
- `holds`: whether a store holds the recorded commit, the one read doctor
  needs as well.
- `copy_of`: where that store keeps its copy, which is the store for those
  nested in it.
- `no_copy`: why `create` can't make the checkout from the local copy.
- `create`: the checkout made either from the local copy
  (`NestedFrom::Local`), its files placed by a `Placer` as a create's are and
  the rest written, then given the remotes of the copy it was made from, or
  from upstream (`NestedFrom::Upstream`) with everything nested in it.
- `discard`: the undo.
- `standing`: where a made checkout stands against its recorded commit: how
  many commits beyond it and behind it, the files no commit holds that a move
  there would overwrite, whether a name holds the commit it stands at, and the
  operation it is stopped in. For git a name is a ref under
  `refs/heads`, `refs/tags` or `refs/remotes` of its store, or under the last
  two in the canonical clone's `modules` copy: a workweave's submodule store is
  cloned from that copy, so it has the copy's branches as its remote's and not
  what the copy fetched.
- `follow`: the move of a made checkout to its recorded commit, or why it is
  left.
- `fetch`: a recorded commit into the copy. It and an upstream `create` are
  the two that reach the network, used only by `fetch_submodules`.

Git:

- `cat-file -e` under `protocol.allow=never`;
- `clone --no-checkout --separate-git-dir` from the store's path, then
  `update-ref --no-deref HEAD`, then `read-tree HEAD`;
- `remote.*` config copied in.

**Why nothing can fetch.** These two hold it, and a test turns red if either
is removed:

- `holds` reads under `protocol.allow=never`. A partial clone
  otherwise fetches an object it lacks from its promisor remote on the read.
- The new repository's only remote, while its files are placed, is the local
  path it was cloned from, and it is not a promisor. The canonical copy's
  upstream remotes, including a partial clone's promisor settings, are written
  by a local `create` only once its files are placed. A file
  the copy lacks is therefore a failed checkout, never a fetch.

A failure at any step discards the checkout and its repository and leaves the
directory empty.

**Files are placed as a member's are.** `fill` (§4) runs on the submodule
checkout with sources derived from the parent's sources: the same submodule
path in every other checkout of the superproject, those at the recorded commit
first. Each source inherits its parent's `reference` standing, so the hardlink
rule of §4 holds unchanged. Then `settle` gives the submodule's files the
member's role, so a `reference` member's submodules are read-only too.

**Nesting.** A submodule's own submodules are populated the same way, one level
at a time. Their copies are looked up under the copy the parent was cloned
from (`<copy>/modules/<name>`), which is where git nests them. A nested
`.gitmodules` URL is never followed.
