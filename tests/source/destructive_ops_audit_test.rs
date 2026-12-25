//! Destructive-operation tripwire.
//!
//! Policy lives in `docs/explanation/destructive-operations.md` —
//! satisfy-the-precondition-or-stop, informed override flags, discards stay
//! recoverable. Read that before editing the allowlist below; this
//! header carries the enforcement-mechanics summary only.
//!
//! Enforcement: this test inventories every destructive call site in
//! `src/` by scanning for the patterns in `TRACKED` (and refusing the
//! patterns in `FORBIDDEN` outright). Adding, moving, or removing a
//! tracked site fails the build here until the `ALLOWLIST` below is
//! updated with the new count and a justification that names which
//! precondition guards the site, what the override consent looks like,
//! and how discards stay recoverable. That is intentional friction:
//! the cheapest moment to catch an unguarded `reset --hard` is the
//! commit that introduces it.
//!
//! Counts are per file and exclude comment lines, so prose mentioning a
//! pattern does not trip the wire. Audit each new site against the
//! policy linked above before bumping its count.
//!
//! A literal count cannot see a new CALLER of an already-counted site,
//! which is the same hazard one step out — so an entry whose justification
//! enumerates callers instead of naming a type gate also carries the
//! measured caller count, repo-wide, in `callers`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// One audited (file, pattern) entry: how many call sites are allowed and
/// why each is safe.
struct Allowed {
    /// Path relative to `src/`.
    file: &'static str,
    pattern: &'static str,
    count: usize,
    /// Wrappers whose callers the justification below ENUMERATES, with the
    /// number of call sites that enumeration accounts for. Empty where the
    /// justification rests on a type gate instead — a proof parameter or a
    /// sealed constructor binds a new caller exactly as it binds an old one,
    /// so such an entry survives one; a prose enumeration does not.
    callers: &'static [(&'static str, usize)],
    justification: &'static str,
}

/// Patterns that identify destructive call sites. Substring match against
/// non-comment source lines.
const TRACKED: &[&str] = &[
    "\"--hard\"",                // git reset --hard
    "remove_dir_all",            // recursive directory deletion
    "remove_file",               // file deletion
    "FILE_FLAG_DELETE_ON_CLOSE", // Windows file deletion, at the close of the handle opened with it
    "symlink::remove(",          // typed symlink unlink (remove_file/remove_dir by link type)
    "\"-D\"",                    // git branch force-delete
    "\"worktree\", \"remove\"",  // git worktree remove
    "--force-with-lease=",       // git push --force-with-lease, leased to a tip
    "\"checkout\"",              // git checkout (worktree overwrite when forced)
    "\"update-ref\"",            // ref surgery
    "\"stash\"",                 // stash flows hide work; drop and clear lose it
    "\"read-tree\", \"-m\"",     // a merge into the real index, rewriting files with -u
    "\"clean\"",                 // git clean: deletes untracked files
];

/// Patterns that must not appear at all. Each introduces a destruction
/// vector this codebase has no audited use for. If you need one, add it to
/// TRACKED with an allowlist entry instead.
///
/// `-M` is here because the branch model has one rename
/// ([`Vcs::rename_local_ref`]) and the uppercase form would let it rename
/// *over* an existing branch — destroying
/// that branch's ref with no proof, and doing it silently,
/// since git stops refusing. The lowercase `-m` refuses, which is what makes
/// a leftover in the way a reported obstacle instead of a casualty.
const FORBIDDEN: &[&str] = &[
    "\"filter-branch\"",    // history rewrite
    "\"checkout\", \"-f\"", // force-checkout bypasses git's dirty refusal
    "\"reflog\"",           // expire/delete cuts the last recovery path
    "\"-M\"",               // git branch -M: renames OVER an existing branch
];

const ALLOWLIST: &[Allowed] = &[
    Allowed {
        file: "git/integrate.rs",
        pattern: "\"update-ref\"",
        count: 4,
        callers: &[],
        justification: "(1) a copy concluded by core: writes \
            CHERRY_PICK_HEAD, the pseudo-ref naming the last commit copied, \
            after `cherry-pick --no-commit` applied the copies, so the \
            checkout stands stopped in the copy until core concludes it; no \
            branch or HEAD moves. (2) resume of a copy whose result is the \
            start's own tree: deletes that pseudo-ref after `cherry-pick \
            --quit`, ending the stop with nothing to commit; no branch or \
            HEAD moves. (3) and (4) the conclusion core composes: moves the \
            branch (or a detached HEAD, with --no-deref) from the start the \
            integration recorded to the commit just written on it, by \
            compare-and-swap, so a tip moved meanwhile fails it.",
    },
    Allowed {
        file: "git/restore.rs",
        pattern: "\"--hard\"",
        count: 1,
        callers: &[],
        justification: "the cancel line's clearing: `reset --hard HEAD` \
            where the VCS would refuse its cancel, only after keep_whole \
            kept the checkout's whole state (HEAD, next-commit record and \
            files, the paths it clears forced in) as a restore point.",
    },
    Allowed {
        file: "git/restore.rs",
        pattern: "remove_dir_all",
        count: 1,
        callers: &[],
        justification: "clear: removes each untracked path in the way of \
            the cancel line's cancel or the reset line's two-way move, after \
            keep_whole kept the whole state with those paths forced in, \
            ignored ones included.",
    },
    Allowed {
        file: "git/bracket.rs",
        pattern: "remove_file",
        count: 2,
        callers: &[],
        justification: "unnamed_file: removes the name of the file it has \
            just created with create_new, a name minted from this process's \
            id and a counter in the temporary directory, so it holds nothing \
            but the empty file whose open handle the caller keeps. \
            test_kill::watch, in test builds only: removes the one-byte kill \
            marker a test's kill line wrote under the git dir, which holds no \
            work and whose removal lets that line end.",
    },
    Allowed {
        file: "git/restore.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "clear: the same removal as its remove_dir_all, for \
            a path in the way that is a file.",
    },
    Allowed {
        file: "git/restore.rs",
        pattern: "\"checkout\"",
        count: 1,
        callers: &[],
        justification: "the reset line's W1: `checkout -q HEAD -- <paths>` \
            puts back the edited paths, only after the head was read at the \
            tip the plan saw and the whole state was kept as a restore point \
            before the marker, so the two-way move that follows meets no \
            edit.",
    },
    Allowed {
        file: "git/restore.rs",
        pattern: "\"read-tree\", \"-m\"",
        count: 1,
        callers: &[],
        justification: "the reset line's W1: the checking two-way merge \
            `read-tree -m -u <from> <starting state>` under the hold and marker; \
            git refuses, writing nothing, where a file differs from its \
            entry on a path the move changes or an untracked file is in \
            the way; no --reset.",
    },
    Allowed {
        file: "git/restore.rs",
        pattern: "\"update-ref\"",
        count: 2,
        callers: &[],
        justification: "head_back, W2: moves the branch HEAD names (or a \
            detached HEAD, with --no-deref) from the tip the restore found \
            to the starting state, by compare-and-swap, after keep_in_slot kept \
            the tip it leaves where nothing else reaches it.",
    },
    Allowed {
        file: "adopt.rs",
        pattern: "remove_dir_all",
        count: 2,
        callers: &[("remove_adopted_dir", 3)],
        justification: "remove_adopted_dir, its one caller of remove_dir_all, \
            tried once and again after making read-only files writable, so a \
            reference member's tree goes on Windows too. Its callers: \
            (1) move_whole, where both the old and the new place of a clone \
            stand: the old one goes only after same_tree reads the two as \
            holding the same entries, bytes, permissions and link targets, so \
            the removal loses nothing the other copy lacks; differing ones \
            refuse, and so do two paths that a link makes one directory. (2) \
            move_whole, a staging copy a killed run left: rwv made \
            it under its own dot-name beside the destination, and the original \
            it copies still stands. (3) move_whole, the original once its copy \
            reads back as the same tree under same_tree and has been renamed \
            into place.",
    },
    Allowed {
        file: "clone.rs",
        pattern: "remove_dir_all",
        count: 1,
        callers: &[],
        justification: "take_back_clone, called by run_clone only after its \
            own clone_repo made the directory: run_clone refused up front \
            when anything was at project_dir, so the directory holds nothing \
            but the clone of a repository that carries no rwv.toml, or that \
            has one under `--init-manifest`, taken back so a retry finds \
            nothing in the way.",
    },
    Allowed {
        file: "add_remove.rs",
        pattern: "remove_dir_all",
        count: 1,
        callers: &[],
        justification: "AddLeftovers::refused, taking back a repository \
            `rwv member add --new` created before it was refused: the bare upstream \
            or the new member. Only a path recorded as Made::Repo, and \
            recorded only after the add saw nothing there, so it holds \
            nothing but what this add put in it: an empty bare repository, \
            or a clone of one, or a fresh `git init`. Never reached once \
            rwv.toml lists the member (a failed install hook leaves the \
            member standing). Directories made to hold them are removed \
            with remove_dir, which refuses a non-empty one.",
    },
    Allowed {
        file: "git/leave.rs",
        pattern: "remove_dir_all",
        count: 1,
        callers: &[],
        justification: "remove_log: rwv's log of operations, .rwv/log, which \
            rwv alone writes and which holds no file of a user's. Reached only \
            under `rwv leave --all`, once every repository has been judged \
            and has let go of its part of the log, where a commit that only \
            the log held became a restore point. The jj engine's own takes \
            the files one by one and leaves an open entry.",
    },
    Allowed {
        file: "git/leave.rs",
        pattern: "\"update-ref\"",
        count: 1,
        callers: &[],
        justification: "release: a refs/rwv/log ref, deleted at the tip it \
            was read at, so one moved since stays and fails the run. Only \
            where each commit it stands on is reached by some ref that is not \
            the log's; one with a last copy goes through drop_unclaimed, \
            which makes a restore point of it.",
    },
    Allowed {
        file: "jj/present/leaving.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "delete, for a file; a directory goes through \
            remove_tree_outlasting_child_handles. Its callers name what they \
            pass: remove_dotjj a checkout's .jj, renamed aside, and what a \
            killed run left aside; remove_own_files the rwv-jj-* entries of a \
            git directory. Before any of it runs, judge refused a .jj that \
            holds a git repository or a workspace no worktree has, and hold \
            put every commit only jj listed on a branch; where that list could \
            not be read, refs/jj/keep stays and still reaches them.",
    },
    Allowed {
        file: "repin.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "commit_after_writing: after a refused migration \
            commit, removes the working file the migration itself created \
            because none stood before it, restoring the state it found; \
            a file that stood before is put back with its bytes instead.",
    },
    Allowed {
        file: "trash.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "delete: removes a file inside a trash slot, which \
            holds only what move_out_and_delete or empty_out_and_delete put \
            there (the path a tree came from, and the tree itself) after its \
            caller judged that tree, or empty() of a slot a killed removal \
            left; a directory there goes through \
            remove_tree_outlasting_child_handles. The caller that judges a \
            member clone is CheckoutRemoval::perform, for the two variants \
            that delete a directory, which also reads the tree again just \
            before the move and refuses changed-since-judged on any \
            difference. A CheckoutRemoval is a sealed type: its \
            variants are private to sync.rs and plan_checkout_removal is \
            its only constructor, so every caller of perform (sync's \
            prune_dropped_repo, and rwv member remove --delete, which in the \
            primary also runs the shared-clone check before it) holds a \
            removal that passed these guards. plan_checkout_removal: both \
            arms behind the uncommitted-changes judgment at the top of the \
            function, which refuses with every checkout derived from a \
            primary store judged beside it (fails safe: a status git \
            cannot read refuses). \
            Each arm additionally establishes WHAT it is about to delete \
            before deleting it, because the two removals are different \
            operations and the preconditions that gate them do not \
            transfer. \
            (1) PRIMARY arm — a DESTROY-STORE: \
            `dest` there IS the canonical store, so the delete would take \
            the object database and the worktree administration of every \
            live workweave checkout of that repo with it. Behind the \
            scan of what the store holds that no remote has \
            (vcs::held_by_no_remote: every ref outside the remote-tracking \
            ones, a detached HEAD, and every commit the VCS lists on no ref, \
            whose commits no remote-tracking branch reaches) AND, in FRONT of the delete, R4 via \
            judge_store_checkouts — no worktree still registered against \
            the store. A workweave's branch holding unpublished commits \
            stays inside that scan's predicate. The scan is fail-CLOSED: a \
            walk git could not take refuses with its own message \
            (mutation-verified by \
            prune_dropped_repo_refuses_when_what_no_remote_has_cannot_be_read). \
            (2) WORKWEAVE arm — a checkout removal, and it is one because \
            the arm proves it rather than inferring it. The divergence \
            refusal covers only the `canonical.exists()` branch, which ends \
            at workweave::release_checkout; the remove_dir_all is in the `else`, where \
            there is no canonical to compare against and that check is not \
            available. So before deleting, the else branch resolves the \
            checkout's actual store (workweave::resolved_worktree_parent, \
            the same helper delete_workweave's is_lone_canonical uses) and \
            compares it against the checkout: a linked workspace has its \
            refdb and objects in a store this delete never touches, and is \
            removable as a working tree. A checkout that IS its own store — \
            inverted topology, joints/clone-topology.md I1, which the \
            absence of a primary-side clone does NOT rule out — is refused \
            with a message naming the path and pointing at `rwv doctor`. \
            An unresolvable store falls back to the checkout path and so \
            refuses too. Mutation-verified by \
            prune_dropped_repo_refuses_a_workweave_checkout_that_is_itself_the_store, \
            with prune_dropped_repo_removes_a_workweave_checkout_linked_into_a_store_elsewhere \
            as the control that the arm still removes what it should.",
    },
    Allowed {
        file: "workweave.rs",
        pattern: "remove_dir_all",
        count: 1,
        callers: &[],
        justification: "remove_tree_outlasting_child_handles, whose callers \
            are: (1) CreateRollbackGuard::take_back, for a directory of a \
            failed create that is a [workweave] copy it began and holds \
            nothing its source does not, a name an integration's tool \
            generates once the hooks may have run, or rwv's own; anything \
            else stays and is named, and no checkout goes through it. \
            (2) delete_workweave: behind the \
            dirty refusal unless --discard-uncommitted, and behind the \
            detached-commits refusal unless the caller holds a \
            DiscardUnlandedConsent — the token minted only from \
            --discard-unlanded at CLI dispatch. \
            Both list what is lost first. The branch deletions inside \
            the same verb each additionally hold their own DestroyProof (R3); \
            this entry covers the directory removal only.",
    },
    Allowed {
        file: "workweave.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "CreateRollbackGuard::take_back: removes a file of a \
            failed create that is a [workweave] copy it began and holds \
            nothing its source does not, or rwv's own. Any other file stays \
            and is named.",
    },
    Allowed {
        file: "workweave.rs",
        pattern: "symlink::remove(",
        count: 2,
        callers: &[],
        justification: "CreateRollbackGuard::take_back: unlinks a [workweave] \
            link a failed create began, where it still resolves to that \
            link's source. \
            materialize_member: unlinks a SYMLINK at a member \
            slot — the shape older releases gave reference members — before \
            creating the worktree there. symlink::remove unlinks the link \
            itself by its Windows type, never following it, so the canonical \
            clone or dangling path it pointed at is never touched. No waiver \
            needed: a link holds no work.",
    },
    Allowed {
        file: "switch.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "JudgedMove::clear: removes, just before a judged \
            move of the project repo (switch, branch create, pull), a file the \
            project's integrations own that the checkout holds untracked and \
            the destination tracks byte for byte (ProjectMove::judge reads \
            both through activate::regenerable_in_the_way), so the move writes \
            it back as it stood. A kill between the removal and the move \
            leaves the generated file missing, which doctor names and the verb \
            run again settles.",
    },
    Allowed {
        file: "symlink.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "the unlink primitive inside symlink::remove, the \
            typed-unlink seam every symlink removal routes through; its \
            callers are the destructive sites and are audited under the \
            symlink::remove( pattern. The remove_dir fallback beside it \
            fires only when the path is verified a symlink, so a real \
            directory is never removed here.",
    },
    Allowed {
        file: "settle.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "settle's unshare: removes the private copy it wrote \
            beside a shared file in the same call, and only when replacing \
            the shared file with it failed. The path is minted there and \
            holds nothing but that copy; the shared file and every other \
            name for it are untouched.",
    },
    Allowed {
        file: "share.rs",
        pattern: "remove_file",
        count: 3,
        callers: &[],
        justification: "names placement itself made in the same call, and \
            nothing else: the probe that asks whether a source can be cloned or \
            linked from at all; a staged clone or link whose rename over a member \
            file failed; and a new link whose file turned out to have write \
            bits, which removes only that new name, never the source's. The \
            member file a staged name would have replaced is untouched.",
    },
    Allowed {
        file: "git.rs",
        pattern: "remove_file",
        count: 2,
        callers: &[],
        justification: "discard_captured_change: deletes a working file the \
            parent commit does not record — the second half of a move whose \
            first half copied it elsewhere. Gated inside the method, not on \
            its callers: the file is read back and must hold exactly the \
            bytes the caller passes as captured, and status must report it \
            untracked, or added with nothing staged its working file does \
            not show. Any other state returns an outcome and touches nothing, \
            so what is deleted is always a byte-for-byte copy of what the \
            caller holds. refresh_paths_if_left: removes the scratch index it \
            built the merge's target tree in.",
    },
    Allowed {
        file: "git/carry_plan.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "Private::fresh: removes a file at a name the call's \
            own Scratch gave it, in the checkout's private git directory, \
            before building a private index there. The name is the owning \
            process's scratch stem, so no other call's file, the checkout's \
            index and its working files are never reached.",
    },
    Allowed {
        file: "git/scratch.rs",
        pattern: "remove_file",
        count: 2,
        callers: &[],
        justification: "remove_scratch_files: removes a call's owner file and \
            the scratch files named for it, under the checkout's private git \
            directory, when the call ends or, for one a killed process left, \
            when no process holds the owner file's lock. Only names rwv gives \
            its own scratch are matched; the checkout's index and working \
            files are never opened for writing.",
    },
    Allowed {
        file: "git/scratch.rs",
        pattern: "remove_dir_all",
        count: 1,
        callers: &[],
        justification: "remove_scratch_files: removes the detached checkout a \
            merge made inside a scratch name in the private git directory. \
            That checkout holds no work of anyone's: it is a copy of a \
            commit, made and merged by the call that owns the name, and \
            a killed call's is swept only once its owner lock is free.",
    },
    Allowed {
        file: "git/linked.rs",
        pattern: "\"worktree\", \"remove\"",
        count: 4,
        callers: &[
            ("remove_linked", 3),
            ("remove_linked_letting_go", 2),
            ("drop_gone", 4),
        ],
        justification: "remove_checkout and its recover, under the bracket \
            in the store's shared state. NOTE the `--force`: git removes a \
            DIRTY worktree, so the removal keeps first, in one reported \
            restore point, every edit, the next-commit record and the commits a \
            detached HEAD holds that no branch reaches, before its marker; \
            the call refuses a checkout another rwv write holds or a kill \
            left interrupted, and compares the checkout with the view it was \
            planned against. recover finishes a killed removal only where \
            HEAD stands where the marker read it (else `Moved`), and keeps \
            first anything written since the keep-first restore point, path by \
            path, before deleting it. A repository nested in the checkout, \
            whose content no restore point keeps, refuses it while that \
            holds what no remote has; only the callers of \
            workweave::remove_linked_letting_go, (1) and (2) here, hand in \
            the ones the operator was named and consented to lose. Every \
            other caller reaches it through workweave::remove_linked, which \
            hands in none: (1) workweave::release_checkout, the \
            one release of a workweave's member checkout, from \
            delete_workweave's member loop behind the dirty refusal unless \
            --discard-uncommitted and the detached-commits refusal unless \
            DiscardUnlandedConsent, after the tier-0 topology precondition, \
            and from CheckoutRemoval::perform's RegisteredWorktree arm, built \
            only behind the uncommitted-changes and divergence refusals; \
            (2) delete_workweave's project repo, behind the same refusals; \
            (3) create rollback, CreateRollbackGuard::take_out, over the \
            checkouts this create began to make, each viewed again right \
            before, one a write left interrupted recovered first by the \
            per-path rule (keeping what was written since); where either \
            refuses, the checkout stays and is named; (4) create's pre-create orphan prune, \
            reached only where workweave_dir does not exist, so its \
            `worktree_path.exists()` guard is false for every pair; (5) rwv \
            abort's removal of a checkout the landing made \
            (sync::run_step, AbortStep::RemoveMade), only one the record \
            journals as made by this landing, holding no operation in \
            progress, ignored file or uncommitted change. \
            The fourth site is RegistrationRepair::DropGone, WITHOUT \
            `--force`, only after it read the registration as unlocked and \
            found nothing at its path, so git drops the administrative entry \
            alone. Its callers are workweave::drop_gone (materialize_member \
            and create_workweave, for the slot they are about to fill, and \
            prune_registrations_under, for registrations at or inside a \
            directory its caller removed or never made, and the rollback of \
            a failed create, for those at or inside a checkout it made, the \
            commits none but that registration holds kept first), check's \
            fix_state_hygiene for a stale-checkout-registration finding, and \
            check::forget_gone_workspace under `--forget-gone-workspace`.",
    },
    Allowed {
        file: "git/linked.rs",
        pattern: "remove_dir_all",
        count: 1,
        callers: &[],
        justification: "register_in_place: removes the staging directory it \
            created empty in the same call, only when the `git worktree add \
            --no-checkout` into it failed. It holds nothing but what that add \
            wrote; the checkout being registered is never under it.",
    },
    Allowed {
        file: "git/linked.rs",
        pattern: "remove_file",
        count: 2,
        callers: &[],
        justification: "delete_all_but_link: the removal's own deletion of a \
            checkout's files, after its keep-first restore point and marker (see the \
            `worktree remove` entry of this file), or recover's finish of a \
            killed one, after it kept what was written since. \
            register_in_place: removes the checkout's `.git` link file, which \
            names a git directory that is not there, so the link git just \
            wrote for the new registration can take its place.",
    },
    Allowed {
        file: "git/restore_backup.rs",
        pattern: "\"update-ref\"",
        count: 3,
        callers: &[],
        justification: "(1) A whole restore's W3: HEAD detached at the commit the restore point's \
            files stood on, by a compare-and-swap naming the tip the restore found \
            (its marker's start), so a HEAD moved since refuses. It runs after the \
            restore kept what stood as a kept-before-restore restore point, which holds \
            the files, the next-commit record and the commit HEAD left; the \
            operator asked for it by name with --whole. (2) anchor: a restore point ref \
            made again at the commit a marker or record names, with an empty old \
            value, so it is created only where no ref of that name stands and \
            replaces nothing. \
            (3) rename_taken_back(): a set-aside's ref renamed taken back, its \
            create and delete in one `update-ref --stdin` transaction, each \
            naming the tip the backup holds, so the commit is never unnamed and \
            a moved ref refuses. It runs only after the restore's writes took \
            every edit the backup holds back into the checkout and left no path, \
            and only where no checkout's marker or record names the backup.",
    },
    Allowed {
        file: "git/restore_backup.rs",
        pattern: "remove_file",
        count: 3,
        callers: &[],
        justification: "(1) tree_from: rwv's own scratch index, in the call's scratch, \
            before it is filled. (2) write_files: a file the restore point holds as absent, \
            removed only where it still holds what the keep-first restore point recorded \
            (classify), so it is in that restore point; a file changed since is left. \
            (3) write_records: the index.lock this call created exclusively, removed \
            when the locked write ends without renaming it over the index.",
    },
    Allowed {
        file: "git/store_view.rs",
        pattern: "--force-with-lease=",
        count: 2,
        callers: &[],
        justification: "Both sites replace a remote branch only while it still \
            holds the tip the caller read, so a remote that moved since refuses \
            instead of losing the move. (1) push, Publish::Tip: a leased replacement only \
            under Replace::Leased, whose Lease is minted only by \
            OverwriteConsent::lease, which exists only for a repo the operator \
            named with rwv push --overwrite; the pushed branch is the PublishRef \
            the caller names, and push.rs keeps the remote tip as a restore point first. \
            (2) push, Publish::Gone: a remote delete takes a DestroyProof, \
            whose landed or backed-up ground it ran the checks for, and \
            refuses one about a local branch or another store.",
    },
    Allowed {
        file: "git.rs",
        pattern: "\"checkout\"",
        count: 3,
        callers: &[],
        justification: "Three sites, none of which can reposition a \
            checkout without first saying which kind of ref write it is \
            performing; the first two are the git backend's own, reached \
            only from its restore. \
            (1) set_detached_head: the ATTACH/MOVE primitive for a HEAD \
            that names no branch. No -f, so git's own refusal to \
            overwrite modified paths still applies. Reached only by abort's \
            switch back of a checkout to the detached starting state it planned, \
            after the working copy the move would discard is kept. \
            (2) attach_head_to: reattaches to an EXISTING local branch. \
            Omitting -b does NOT make git refuse an absent branch — it \
            invents one from a remote-tracking ref (checkout.guess), or \
            detaches when the name is a tag's, or treats the name as a \
            pathspec and reverts uncommitted edits to that path, all \
            exiting 0. So the refusal is rwv's: the branch tip is resolved \
            through refs/heads/<name> first and an absent branch is an \
            error before git runs, with --no-guess and the -- terminator as \
            defense in depth for the window after the check. No -f, so \
            git's own refusal to overwrite modified paths still applies. \
            Reached only by abort's switch back of a checkout to the branch \
            its starting state names, after the working copy the move would \
            discard is kept. \
            (3) NestedCheckouts::follow: moves a submodule's checkout to the \
            commit its member records (`checkout --detach <commit>`, no -f), \
            only where that checkout is on no branch, holds no edits by its \
            own status, and stands on a commit another ref of its store \
            holds, so nothing it leaves is lost; anything else is left with a \
            line.",
    },
    Allowed {
        file: "git.rs",
        pattern: "\"--hard\"",
        count: 1,
        callers: &[("discard_edits_kept", 1)],
        justification: "discard_edits_kept(): the reset to HEAD that lets a \
            checkout switch back over edits that collide with its saved \
            branch, only in the workspace abort runs in, and only after the \
            edits are kept as a restore point in the same function; HEAD does not \
            move, so no commit is touched. The restore's own resets run in \
            its bracketed steps in git/restore.rs, the only way to reach a \
            savepoint-driven rewind.",
    },
    Allowed {
        file: "git.rs",
        pattern: "\"update-ref\"",
        count: 2,
        callers: &[],
        justification: "(1) create_from_copy(): \
            detaches HEAD, with --no-deref, in a submodule repository the \
            same call cloned an instant before and that nothing else has \
            seen; its branches are left as the clone made them; it touches \
            no user ref. \
            (2) unmake_cloned_branch(): deletes the local branch a \
            `clone --no-checkout` made of the remote's default, in the \
            repository the same clone_repo call created an instant before, \
            compare-and-swap from the tip the clone gave it. No file stands \
            on it and nothing has read it; its commits are the remote copy's, \
            which stays. The checkout is left on a branch with no commit, \
            for a Switch to make the declared branch where it starts, so a \
            member born at a pin behind the remote never needs a rewind.",
    },
    Allowed {
        file: "git.rs",
        pattern: "\"read-tree\", \"-m\"",
        count: 1,
        callers: &[("refresh_paths_if_left", 3)],
        justification: "refresh_paths_if_left, the one write of a drift \
            refresh: a two-way merge from the moved-from tip to that tip's \
            tree with the stale paths taken from HEAD, so in an index that \
            exists every other path is one both sides agree on and git keeps \
            its index entry and file; an index with no entries reads no \
            moved-from tip, so the merge never runs as an initial checkout. \
            git itself refuses the merge where a stale path's index entry or \
            tracked file no longer holds the moved-from tip's content or an \
            untracked file is in the way; no --reset. What git's check passes \
            (an ignored file or directory where HEAD adds a path, a tracked \
            file deleted from disk) is checked immediately before the spawn. \
            Reached from git/bring.rs: a bring-up's U1 (the files scope, \
            run through a copy of the checkout's index so the checkout's own \
            index is untouched, over the residue read under the checkout's \
            hold and compare) and U2 (the index-only scope over the planned \
            paths), and recover's finish of an interrupted bring-up, one \
            call per scope over the paths still at the moved-from tip.",
    },
    Allowed {
        file: "git/bring.rs",
        pattern: "\"read-tree\", \"-m\"",
        count: 2,
        callers: &[],
        justification: "(1) set_aside_steps' move: the checking two-way merge \
            `read-tree -m -u <files_at> <tip>` on the checkout's own index, \
            under the checkout's hold and marker, after the set-aside paths \
            were kept in a whole-state restore point and taken out. git refuses, \
            writing nothing, where any file differs from its entry on a path \
            the move changes, so an edit made after the restore point is never \
            overwritten; no --reset. (2) rewritten_step: the same checking \
            two-way merge from the tip to the rewrite of it the op-keyed \
            record names, under the hold and marker, planned only where no \
            edit stands on a path the move writes; git's own check refuses \
            an edit made since.",
    },
    Allowed {
        file: "git/bring.rs",
        pattern: "\"update-ref\"",
        count: 8,
        callers: &[],
        justification: "(8) rewritten_step: moves the branch from the tip \
            to the rewrite of it the op-keyed record names, by \
            compare-and-swap from the tip the plan read, after the files \
            moved; a branch moved meanwhile fails it. \
            (1) append_standing and (2) take_files_as_edits: a \
            HEAD reflog entry by a compare-and-swap whose old and new values \
            are both the tip, so it moves no ref and fails where HEAD names \
            anything else. (3) resolve_move's advance: moves the branch \
            from the start the marker recorded to the target it intended, by \
            compare-and-swap, only after recover found HEAD at that start. \
            (4) resolve_move's switch: creates the target branch where \
            absent, refusing an existing one (empty old value). (5) \
            resolve_move's detach: points HEAD, with --no-deref, at the \
            commit the marker intended, after recover found HEAD at the \
            marker's start. (6) write_record: creates the op-keyed record \
            under refs/rwv/records. (7) release: deletes it once its \
            operation has read it.",
    },
    Allowed {
        file: "git/bring.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "write_paths_from: removes the file of a path whose \
            entry the commit it writes from lacks, only for paths the caller \
            classified as holding the start's content (a recover's finish, \
            a set-aside's take-out of a path that still holds what the \
            whole-state restore point recorded); any other file is left and kept \
            in a reported restore point.",
    },



    Allowed {
        file: "git/carry_plan/write.rs",
        pattern: "\"read-tree\", \"-m\"",
        count: 1,
        callers: &[],
        justification: "write_files: the carry's file writes, `read-tree -m -u` \
            on a private index from the snapshot of the files to the planned \
            files. git compares every file it writes with the snapshot first \
            and refuses the whole write where one changed; a finish builds \
            both trees with every file not at its input as it stands, so only \
            files still holding what the restore point K keeps are written.",
    },
    Allowed {
        file: "git/carry_plan/write.rs",
        pattern: "\"update-ref\"",
        count: 2,
        callers: &[],
        justification: "(1) keep_backup: drops the carry restore point ref it just \
            created, by its old value, when an object the restore point names was \
            pruned before the ref anchored it; the planning starts over. \
            (2) set_head: HEAD detached with --no-deref at the commit the \
            files hold (set back) or at the tip they were carried onto; no \
            branch moves, and the marker names the carry before it runs.",
    },
    Allowed {
        file: "git/carry_plan/write.rs",
        pattern: "remove_dir_all",
        count: 2,
        callers: &[],
        justification: "The carry's own scratch directory in the checkout's \
            git dir, which only rwv writes: removed by a fresh run before it \
            starts and by the call's last step.",
    },
    Allowed {
        file: "git/carry_plan/write.rs",
        pattern: "remove_file",
        count: 2,
        callers: &[],
        justification: "(1) the test-only smudge filter's counter file. \
            (2) IndexLock's drop: the `index.lock` the carry itself created \
            exclusively and has not renamed over the index, after a step \
            between them failed.",
    },
    Allowed {
        file: "git/backup.rs",
        pattern: "\"update-ref\"",
        count: 3,
        callers: &[],
        justification: "(1) write_backup_ref: creates \
            refs/rwv/backup/<branch>/<id> where no ref of that name exists \
            (or one already holds the same tip), so it adds a ref and moves \
            or removes none. Its only entry is StoreOps::keep, the sole \
            producer of a BackupWitness. \
            (2) drop_backup_ref: deletes one ref under refs/rwv/backup/ \
            only while it holds the tip the listing read; the \
            caller's pin rule runs first, and the operator names the \
            repo (`rwv restore-point drop <repo>`) or runs `rwv restore-point prune`, \
            which drops only restore points a branch already reaches in full. \
            (3) write_backup_ref, for an abort slot: points the fixed name \
            refs/rwv/backup/<branch>/aborted or .../aborted-working-copy at \
            the tip abort keeps, over what the slot held. The slot is one \
            deep by design, as the VCS's own record of the last tip a reset \
            moved off is; what it held stays in the ref's own log until \
            that expires.",
    },
    Allowed {
        file: "git/merge.rs",
        pattern: "\"update-ref\"",
        count: 1,
        callers: &[],
        justification: "update_branch_ref: moves a local branch from the tip the caller \
            read to a new one by a compare-and-swap naming the expected old \
            value, so a branch another verb moved meanwhile is never \
            overwritten. Its caller is execute_ref_restore (puts back, for \
            abort's branch line, a branch filed as a starting state only where it \
            still sits at the tip the plan read, that tip kept first).",
    },
    Allowed {
        file: "git/store_view.rs",
        pattern: "\"update-ref\"",
        count: 9,
        callers: &[],
        justification: "(1) move_branch: moves a local branch by a \
            compare-and-swap naming the tip the caller planned against (the \
            empty value for a birth, so a branch that exists is never \
            overwritten). A move off a tip needs its warrant first: a \
            fast-forward checked by ancestry, or a BackupWitness of exactly \
            that tip in this store; and it refuses a branch any checkout \
            holds. (2) the same command spelled in the argument list of the \
            error those refusals return; it is not a call. (3) \
            file_savepoints: one `update-ref --stdin` transaction that \
            writes only under refs/rwv/pre-op/<key>/, deleting the \
            checkout's earlier starting state at the tip it was read at and \
            verifying each branch it files at the tip the caller read, so \
            it files all or none. (4) drop_savepoints: one transaction \
            deleting refs under refs/rwv/pre-op/<key>/, each at the tip it \
            was read at; KeepUnreached keeps each tip no branch reaches as \
            a restore point first. (5) delete_local: `update-ref -d <ref> <tip>` \
            for BranchMove::Gone, a compare-and-swap at the tip a \
            DestroyProof names (R3: an opaque struct over a private enum \
            whose constructors RUN the check they certify, landed or \
            backed_up under DiscardUnlandedConsent). It refuses a proof \
            about a remote or another store, and a branch checked out in \
            any worktree. (6) the same command spelled in the argument list \
            of the error those refusals return; it is not a call. (7) \
            drop_unclaimed: `update-ref -d <ref> <tip>` of one reference \
            under refs/rwv/ that no key or restore point names, a compare-and-swap \
            at the tip the view read, after keeping that tip as a restore point \
            when no branch reaches it; it refuses a reference outside \
            refs/rwv/ or one naming no commit. (8) the same command spelled \
            in the argument list of that refusal; it is not a call. (9) the \
            same for file_savepoints' refusals.",
    },
    Allowed {
        file: "git/records.rs",
        pattern: "\"update-ref\"",
        count: 1,
        callers: &[],
        justification: "advance_records_ref: moves the local records branch \
            from the tip the caller read to the commit it built on that tip \
            (or creates it where none exists), by a compare-and-swap that \
            names the expected old value, so a ref another verb moved \
            meanwhile is never overwritten and the call reports it as lost. \
            The records branch holds no weave state a checkout reads; its \
            only callers are the records store's writers, which merge the \
            current tips into what they write.",
    },
    Allowed {
        file: "git/replay.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "remove_replay_records: removes the files named `rwv-replayed-*` in the checkout's private \
            git directory, which only rwv's own rebases write, once the op \
            that reads them has ended; no ref, index or working-tree file.",
    },
    Allowed {
        file: "activate.rs",
        pattern: "symlink::remove(",
        count: 4,
        callers: &[],
        justification: "(1) activation-symlink cleanup: only symlinks that \
            are in the integration-owned set AND resolve into projects/. \
            (2) foreign-shared-name cleanup: only top-level symlinks whose \
            target is exactly projects/<other-project>/<same-name> — rwv's \
            own surfacing of a shared name out of a project the weave root \
            does not present — and only while surfacing the one it does. \
            Recoverable by re-surfacing that other project. \
            (3) unsurface_undeclared: links at names the presented project no \
            longer declares. This one is guarded by a TYPE rather than by a \
            checked condition at the site, which is why no caller enumeration \
            appears above for it and why a new caller cannot widen it. It \
            takes &[UndeclaredLink] and no root; UndeclaredLink has private \
            fields and no public constructor, so the only values in existence \
            are those undeclared_project_links minted on the branch where all \
            four conjuncts held — symlink read without following, rwv's own \
            surfacing shape for that path, resolving into the PRESENTED \
            project, and a name the project does not declare. A regular file \
            cannot be expressed as an argument, and neither can a path this \
            scan did not classify. \
            The consent is --remove-undeclared-links on `rwv materialize`, \
            minted only in cli::dispatch and named for what it destroys. \
            `rwv doctor` reports each link with its target and names that \
            command, and has NO --fix arm for it: on disk rwv cannot tell its \
            own residue from a link an operator made at the same shape, so the \
            loss list is shown and the choice is left. Recoverable without \
            rwv: unlinking destroys no content — the file each link pointed at \
            is untouched — and the finding prints the exact target, so the \
            link is reconstructable from the report that named it. \
            (4) SurfacingJournal::roll_back: unlinks only links the same \
            surface_symlinks call created — each recorded in the journal at \
            the moment symlink::create returned Ok — and only after that call \
            failed, ahead of re-creating every link the call had removed. The \
            journal is a private type with private fields, built and consumed \
            inside one call, so no other path can be put on its list. No \
            consent: the call is undoing its own act. Recoverable: what it \
            returns to is the weave root as the call found it, and re-running \
            the verb makes the link again.",
    },
    Allowed {
        file: "root_write.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "remove_entry, unlinking a real file at the weave-root path of a \
            lock an ecosystem tool writes through its link (Cargo.lock, package-lock.json, \
            pnpm-lock.yaml, uv.lock, go.work.sum). Two routes. (1) An adoption op: the \
            file's bytes have just been written to the project copy in the same journal — \
            the Write op precedes the Remove — or already equal it, and the verdict that \
            allowed it is that the project copy was absent, identical, or still the \
            generation the owned-digest ledger records; any other state is a conflict, \
            reported, and both files are left. Only a verb that may write reaches it \
            (SurfacingMode::Repair, or taking the outgoing project's file home on a \
            switch). (2) FileJournal::roll_back of a path the same pass created. No \
            consent: nothing removed here exists nowhere else. Recoverable: the project \
            copy holds the bytes, and the link now standing at the path reads them.",
    },
    Allowed {
        file: "root_write.rs",
        pattern: "symlink::remove(",
        count: 1,
        callers: &[],
        justification: "remove_entry's other arm, reached only from \
            FileJournal::roll_back: a failed pass putting a path back to what it held, \
            removing whatever stands there before restoring the prior file or link. The \
            adoption ops it undoes only ever remove regular files, so a link here is one \
            the same pass's rollback is replacing. Unlinking destroys no content.",
    },
    Allowed {
        file: "activate.rs",
        pattern: "remove_file",
        count: 3,
        callers: &[],
        justification: "deactivate's .rwv-active removal moved to \
            workspace.rs's clear_active_project, audited under state_file.rs; \
            the two symlink unlinks moved behind symlink::remove, audited \
            under that pattern. \
            (3) settle_arrived_drift's regenerate arm. Precondition: the file \
            is named by the owned-digest ledger AND its bytes differ from the \
            digest recorded when rwv accepted its generation — a fully-owned \
            generated file, whole-delete safe by the declaration that put it \
            there. Bare materialize REFUSES and lists every path it would \
            discard, so the override is informed by the run before it; the \
            consent is --regenerate-drifted, named for the discard, minted \
            only in cli::dispatch and unforgeable elsewhere. NOT recoverable \
            by rwv: the discarded bytes are content rwv never accepted, so no \
            digest, starting state or copy of them exists — `rwv explain \
            materialize` says so at the flag. \
            (4) strip_disabled_integrations. Precondition: the integration is \
            disabled in rwv.toml AND the file is one its own \
            `owned_paths_on_disk` reports as WholeFile — rwv wrote all of it, \
            proven by the ownership marker on the workspace file that made rwv \
            the author, never by the file merely being present. A hybrid file \
            the operator co-owns is never removed here; it goes through the \
            integration's strip, which keeps their content. The consent is the \
            verb: `rwv doctor` reports the finding with every path it would \
            remove and has NO --fix arm, so `rwv materialize` is the operator \
            re-running against that list, and the strip names each path as it \
            acts. Recoverable by re-enabling the integration and running \
            `rwv doctor --fix`, which regenerates every artifact removed here \
            except the ecosystem lock, whose next generation is the ecosystem \
            tool's to produce. \
            (5) RestorePoint::restore, on an intent verb's regeneration that \
            failed before any install hook ran (ActivationFailure::BeforeHooks). \
            Precondition: the path was ABSENT when RestorePoint::take read it, \
            immediately before the verb wrote its manifest, and is a regular \
            file now; and it is rwv.toml, the owned-state ledger, or an owned \
            path under the manifest before or after the edit — all inside \
            projects/<project>/; the ledger's own unlink goes through \
            StatePath::remove, audited under state_file.rs. So the file is one \
            the failed regeneration created. No consent: the verb is undoing its own write, and the \
            error it returns says the change was put back. Recoverable: the \
            file is a derivation of the refused edit, and re-running the verb \
            once its cause is fixed regenerates it. The one case that removes \
            content rwv did not write is another writer creating that same \
            file inside the verb's own regeneration.",
    },
    Allowed {
        file: "op_state.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "clear_owner: removes .rwv-op.running, the lock file \
            liveness::beside names for the owner record, just before the \
            record itself. Its path is derived from OwnerRecord::path_in, not \
            passed in, and it holds only the pid and host of the process that \
            runs the operation: rwv-internal bookkeeping, never user data. It \
            goes wherever the record goes, under the record's own \
            preconditions (StatePath::remove, audited under state_file.rs), so \
            the next operation makes a lock file of its own.",
    },
    Allowed {
        file: "state_file.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[("clear_active_project", 5)],
        justification: "StatePath::remove, the one unlink of a state file. A \
            StatePath names only a file of the closed StateFile list, and only \
            StateFile::in_dir builds one, so what this removes is rwv-internal \
            bookkeeping, never user data, and the type gate binds a new caller \
            exactly as it binds an old one. Callers: clear_owner and \
            clear_lease (op_state), RestorePoint::restore (activate; audited \
            under activate.rs (5)), and clear_active_project (workspace). \
            clear_active_project removes the .rwv-active pointer. It is \
            unconditional here by design — the pointer's owner cannot know \
            which caller's precondition applies, so each caller establishes \
            its own in FRONT of the call, and the entry an auditor reads is \
            this one regardless of how many callers there are. \
            Three callers are doctor --fix arms and one is rwv adopt. \
            (1) dangling pointer: the named project's directory \
            is gone, so the pointer selects nothing that exists. \
            (3) unreadable pointer: the file is empty, unreadable, or holds \
            text that is not a project name. rwv never writes such a file and \
            no verb acts on it — each refuses instead — so it selects nothing \
            and its removal discards no selection. \
            (2) weave-root identity conflict: the precondition \
            is evidence the tree does not contain. \
            classify_weave_root_identity emits the fixable RegisteredWorkweave \
            sub-kind only when the marker names THIS workspace's primary AND \
            that primary's .rwv-workweave-index records this exact directory \
            as one of its workweaves. Under that precondition the pointer is \
            provably redundant — the marker beside it and the registry entry \
            above it each already name the project, which is the pointer's \
            entire content — so the delete discards no fact that survives only \
            here. Every other shape (unreadable marker, foreign primary, \
            unregistered directory) takes the report-only Unwitnessed arm and \
            --fix touches neither file: with no external witness, deleting one \
            would be a guess, and the marker carries primary/parent values \
            that do NOT exist elsewhere. The marker is never the file deleted. \
            An absent pointer succeeds rather than erroring, which is what \
            lets a caller skip its own existence probe; it widens nothing, \
            since deleting nothing destroys nothing. \
            (4) rwv adopt, in the weave a project leaves: the pointer names \
            that project, as the operation's record read it before anything \
            moved, and the project's directory is about to move out of that \
            weave, so the pointer would select nothing that exists there; the \
            record keeps the selection, and rwv abort writes it back. \
            (5) rwv abort of an adoption, in the weave the project came to: \
            the pointer names the project the adoption selected there, which \
            the record says no project was selected before, and the project \
            is about to move back out.",
    },
    Allowed {
        file: "liveness.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "release_unreachable: removes a short claim file \
            (.rwv-fetch.lock, rwv-workweave-index.lock, \
            .rwv-owned-digests.lock), rwv-internal bookkeeping and never user \
            data, only on `rwv doctor --fix --release-unreachable-claims <path>`, \
            consent the operator gives by that flag's name for that path, and only while \
            the file still records the holder the finding reported and the \
            filesystem still gives no lock to read its liveness from.",
    },
    Allowed {
        file: "durable_file.rs",
        pattern: "remove_file",
        count: 9,
        callers: &[],
        justification: "Temp-file cleanup for the two publish modes, never \
            able to name the published file itself, plus the claim release. \
            (1) staged_temp, when the \
            content write or its fsync failed. (2) replace, when the rename \
            failed. (3) create_new's always-runs cleanup after link(2), which \
            consumes the temp's role whether or not the link took. (4) \
            ClaimFile::remove, releasing a claim file \
            (.rwv-workweave-index.lock, .rwv-owned-digests.lock), which is \
            rwv-internal bookkeeping and never user data. The path is the \
            value's own, not a parameter, and claim() is the type's only \
            constructor and builds one only after it held that path, so a \
            ClaimFile that exists names a file this process held. \
            Unlinking is the whole release, and release reports a removal \
            that keeps failing rather than dropping it. (10) claim, taking \
            over a claim file on a filesystem with no advisory locks: removed \
            only once the file names a process on this host that no longer \
            runs. (5) \
            remove_named, the landing claim's takeover lock: called only on \
            a lock its own op created with create_new, or one `rwv abort` \
            of that op finds naming it, so it removes rwv-internal \
            bookkeeping of an op that is ending, never user data. (8) and \
            (9) refuse_without_exclusive_publish, removing the probe's own \
            temp and the temp-shaped name it published that temp onto, both \
            created by this call a moment earlier and never a published \
            file's name. (6) \
            remove_if_abandoned on unix: the sweep a publish \
            runs over temps beside its target named <a name beginning with \
            the target's>.tmp.<pid>.<16 hex digits>.<serial>, a spelling only \
            staged_temp makes. It removes one only once no writer holds it, \
            after taking the advisory lock its writer holds for the \
            whole publish, which the kernel drops when the writer dies. \
            A writer whose temp a sweep met in the \
            instant before it held it stages it again. The Windows sweep \
            is this file's FILE_FLAG_DELETE_ON_CLOSE entry. Sites (1)-(3): every \
            site unlinks only the sibling temp this call created moments \
            earlier, named <file>.tmp.<pid>.<key>.<serial>: the pid keeps \
            processes apart, a key drawn once per process keeps a process \
            that reuses a pid from spelling a dead one's temp, and a \
            process-local AtomicU64 keeps threads within one process apart, \
            so no other writer can be holding that name. Both components are \
            structural — an earlier revision used a nanosecond timestamp for \
            the intra-process half and two barrier-synchronized threads \
            collided on it, each unlinking the other's in-flight temp, so \
            \"unique\" here must NOT be re-derived from a clock. No waiver \
            needed: an orphan temp is scratch, and leaving it behind is the \
            worse outcome — a later reader trips over it.",
    },
    Allowed {
        file: "durable_file.rs",
        pattern: "FILE_FLAG_DELETE_ON_CLOSE",
        count: 1,
        callers: &[],
        justification: "held_to_remove, the Windows half of the sweep a \
            publish runs over temps beside its target named <a name \
            beginning with the target's>.tmp.<pid>.<16 hex digits>.<serial>, \
            a spelling only staged_temp makes. The open that carries the \
            flag asks for delete access and shares none, so it fails while \
            the temp's writer holds it open, and while it is open no rename \
            can move the temp to the published name: Windows deletes \
            through the handle, which would follow the file there, and a \
            rename needs delete access to its source. So what the close \
            deletes is still named as a temp. A writer whose temp a sweep \
            took after it let go stages it again.",
    },
    Allowed {
        file: "file_plan.rs",
        pattern: "remove_file",
        count: 2,
        callers: &[],
        justification: "Draft::remove_file only holds the removal in memory, \
            and each integration that calls it is counted under its own file. \
            The other site is Draft::write, which carries out what was held.",
    },
    Allowed {
        file: "scratch.rs",
        pattern: "remove_dir_all",
        count: 1,
        callers: &[],
        justification: "ScratchRoot's drop: the folder it created itself, \
            under a name that did not exist, in the temp directory. The weave \
            stands in it as links, which are unlinked and not followed.",
    },
    Allowed {
        file: "scratch.rs",
        pattern: "symlink::remove(",
        count: 2,
        callers: &[],
        justification: "put_beneath_links: links of that same folder, which \
            it made, replaced by a folder of links or by the given file.",
    },
    Allowed {
        file: "integrations/merge.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "strip_deactivate: marker-gated; file deleted only \
            when semantically empty after stripping rwv-owned keys — \
            user-held files (no marker) are never touched.",
    },
    Allowed {
        file: "integrations/vscode_workspace.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "strip_workspace_file: marker-gated; deletes the \
            .code-workspace only when the strip leaves nothing but rwv's own \
            seeded git.* settings still at their seeded values. A user-added \
            folder entry, an exclude key the marker does not claim, any other \
            block, or a changed git.* value keeps the file.",
    },
    Allowed {
        file: "integrations/uv_workspace.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "strip_workspace_sources: removes `[tool.uv.sources]` \
            entries whose value is `{ workspace = true }`, prunes the \
            emptied parent tables, and deletes pyproject.toml only when the \
            document is left with nothing at all. It writes the stripped \
            document back otherwise, so anything else in the file survives. \
            Marker-gated by its caller: deactivate reads has_our_marker \
            BEFORE strip_deactivate (which removes the marker) and calls this \
            only when we owned the file, so an unmarked, hand-authored \
            pyproject.toml keeps its workspace-true sources and is never \
            emptied or deleted. Before this gate the call was unconditional; \
            the guard is mutation-verified by the \
            deactivate_leaves_unmarked_* tests in uv_workspace.rs.",
    },
    Allowed {
        file: "integrations/npm_workspaces.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "package-lock.json removal on deactivate, gated on \
            rwv's ownership marker in package.json.",
    },
    Allowed {
        file: "integrations/gita.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "gita/repos.csv + groups.csv are fully rwv-owned \
            generated files; the directory itself survives if the user \
            added anything to it.",
    },
    Allowed {
        file: "integrations/cargo_workspace.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "prune_empty_cargo_config on deactivate: deletes \
            <root>/.cargo/config.toml ONLY when it's semantically empty \
            (parse-checked; unparseable content is left alone). The \
            strip_marked_patch_entries pass that runs just before is \
            marker-gated — only rwv-decorated `[patch.<reg>].<crate>` \
            entries are removed, so user-authored linker flags, per-target \
            settings, or hand-authored (unmarked) patch entries survive and \
            keep the file non-empty. The parent .cargo/ dir is pruned via \
            remove_dir (not remove_file) and only when empty.",
    },
    Allowed {
        file: "integrations/go_work.rs",
        pattern: "remove_file",
        count: 2,
        callers: &[],
        justification: "both sites unlink `<workspace_root>/go.work`, never \
            the canonical `<output_dir>/go.work`: the post-copy unlink sits \
            inside `if !same_file`, whose canonicalized comparison exists \
            precisely to keep a symlink-to-self out of the delete. In the \
            production layout output_dir != workspace_root, and the \
            workspace-root path is the framework's activation symlink rather \
            than a copy — so the error-path unlink (which is NOT behind the \
            same_file guard) removes a link, not content: unlinking a \
            symlink does not follow it, and the `go work` commands have \
            already written through it into the canonical file.",
    },
    Allowed {
        file: "jj/log_ref.rs",
        pattern: "remove_dir_all",
        count: 1,
        callers: &[],
        justification: "One in a unit test, which removes a log directory it \
            made in its own temporary directory. No production site.",
    },
    Allowed {
        file: "oplog/tests.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "A unit test removes the entry file it just wrote in \
            its own temporary directory, to write it again from its text. No \
            production site.",
    },
    Allowed {
        file: "jj/hold.rs",
        pattern: "remove_file",
        count: 6,
        callers: &[],
        justification: "only names rwv made: each is written, with its file identity, \
            into the store's lock file, which this process holds, before \
            it appears. (1) a ref's or HEAD's lock a killed holder left, \
            only where the file at that name is still the one written \
            down. (2) and (3) the staged file a lock is linked from. (4) \
            to (6) the locks in this holder's own list, on settling a \
            kill, on the last let-go and on one lock's. A lock someone \
            else made is in no list and stays.",
    },
    Allowed {
        file: "jj/pending.rs",
        pattern: "remove_dir_all",
        count: 2,
        callers: &[("remove_own_tree", 3)],
        justification: "(1) remove_own_tree, rwv's own, which has three callers. \
            (a) set_aside: the directory beside a checkout's index where \
            an earlier write kept what it replaced, before this write sets \
            its own aside; no note stands for the earlier one, since a note \
            is settled before any write under the store's lock, and a \
            settle that cannot be done refuses the write. (b) drop_aside: \
            the same directory once its note is gone, or when setting it \
            aside failed; a failure is ignored and leaves the directory, \
            which holds only copies of what a write that has ended \
            replaced, and the next write at that checkout removes it first \
            and reports a failure. (c) unmake_half_made: the .jj of a \
            checkout that a killed call was making, which its mark names \
            and the store's lock says no other call is making; a .jj holds \
            jj's own state, never a file of a person's, and the mark goes \
            only once it is whole. Known and left: the mark is written \
            before the .jj is there, so where a kill falls between the two \
            and a person runs `jj git init --colocate` there before the \
            next rwv, that .jj is theirs, and the next rwv removes it; the \
            commits' objects stay in git. (2) git's stop directories in a \
            checkout's git dir, put back from the copy the note's write \
            kept of them.",
    },
    Allowed {
        file: "jj/pending.rs",
        pattern: "remove_file",
        count: 5,
        callers: &[],
        justification: "under the store's lock. (1) a git stop file put back from the \
            copy kept of it. (2) the staged index about to be renamed over \
            the index. (3) an index a write that is put back made where \
            there was none, under that index's lock. (4) and (5) the mark \
            of a .jj under way, rwv's own.",
    },
    Allowed {
        file: "jj/write.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "runs under the store's, git's and jj's locks after the note \
            that puts it back: the files the change names to clear, each \
            held by a capture first and refused where a link stands above \
            it.",
    },
    Allowed {
        file: "jj/checkout.rs",
        pattern: "remove_file",
        count: 4,
        callers: &[],
        justification: "(1) to (3) the scratch index a commit's hooks run on, rwv's \
            own, made by this call in the git dir. (4) a file HEAD's \
            commit does not hold, only where it still holds the bytes the \
            caller captured of it and nothing of it is staged.",
    },
    Allowed {
        file: "git_settings_tests.rs",
        pattern: "\"checkout\"",
        count: 1,
        callers: &[],
        justification: "test-only: has git write one file of a fixture repository anew, in \
            the test's own temp dir.",
    },
    Allowed {
        file: "git_settings_tests.rs",
        pattern: "remove_file",
        count: 3,
        callers: &[],
        justification: "test-only: a file and a link of a fixture checkout, and its \
            .gitmodules, in the test's own temp dir.",
    },
    Allowed {
        file: "jj/waiting_tests.rs",
        pattern: "\"--hard\"",
        count: 1,
        callers: &[],
        justification: "test-only: what a git user does to a checkout that waits, \
            in a fixture repository in the test's own temp dir.",
    },
    Allowed {
        file: "jj/waiting_tests.rs",
        pattern: "\"update-ref\"",
        count: 1,
        callers: &[],
        justification: "test-only: drops the refs jj itself keeps the copies with, in \
            a fixture repository, so that rwv's own is all that holds them.",
    },
    Allowed {
        file: "jj/waiting_tests.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "test-only: a file a fixture commit deletes.",
    },
    Allowed {
        file: "jj/leave_tests.rs",
        pattern: "\"stash\"",
        count: 2,
        callers: &[],
        justification: "a test's own stash, made and listed in its tempdir.",
    },
    Allowed {
        file: "jj/leave_tests.rs",
        pattern: "\"update-ref\"",
        count: 3,
        callers: &[],
        justification: "a test's own refs, made in its tempdir.",
    },
    Allowed {
        file: "jj/leave_tests.rs",
        pattern: "remove_dir_all",
        count: 3,
        callers: &[],
        justification: "what a test itself made in its tempdir: a worktree, a \
            jj workspace and a .jj that a user deletes.",
    },
    Allowed {
        file: "jj/leave_tests.rs",
        pattern: "remove_file",
        count: 2,
        callers: &[],
        justification: "the operation heads of a store a test made in its \
            tempdir, so that it does not open.",
    },
    Allowed {
        file: "jj/waiting_tests.rs",
        pattern: "remove_dir_all",
        count: 1,
        callers: &[],
        justification: "a checkout a test itself made in its tempdir and \
            deletes as a user would.",
    },
    Allowed {
        file: "jj/write_tests.rs",
        pattern: "remove_file",
        count: 6,
        callers: &[],
        justification: "test-only, in the test's own temp dir: an index.lock, removed as \
            the git command that held it would, and the lock files of a store whose \
            holder the test killed, as they are gone where rwv has left.",
    },
    Allowed {
        file: "jj/write_tests.rs",
        pattern: "\"update-ref\"",
        count: 3,
        callers: &[],
        justification: "test-only: moves a branch of a fixture repository the test \
            made in its own temp dir, as a git user beside rwv does.",
    },
    Allowed {
        file: "jj/write_tests.rs",
        pattern: "\"--hard\"",
        count: 1,
        callers: &[],
        justification: "test-only: takes a fixture repository in the test's own temp \
            dir back to its first commit, before anything under test runs.",
    },
    Allowed {
        file: "jj/along_tests.rs",
        pattern: "remove_file",
        count: 6,
        callers: &[],
        justification: "test-only: a file of the fixture repository the test made \
            in its own temp dir, deleted as one side of a merge or once the test has \
            read it.",
    },
    Allowed {
        file: "jj/along_tests.rs",
        pattern: "\"update-ref\"",
        count: 1,
        callers: &[],
        justification: "test-only: moves a branch of a fixture repository the test \
            made in its own temp dir, as a git user beside rwv does.",
    },
    Allowed {
        file: "jj/along_tests.rs",
        pattern: "\"worktree\", \"remove\"",
        count: 1,
        callers: &[],
        justification: "test-only: a second checkout of the fixture \
            repository, which the same helper added and committed in.",
    },
    Allowed {
        file: "jj/along_tests.rs",
        pattern: "\"checkout\"",
        count: 1,
        callers: &[],
        justification: "test-only: throws one edit of a fixture repository away, \
            as a git user does, for the undo under test to find it gone.",
    },
    Allowed {
        file: "jj/hold.rs",
        pattern: "\"clean\"",
        count: 1,
        callers: &[],
        justification: "names git's setting filter.<name>.clean, whose command is told \
            of the held store; no git clean is run.",
    },
    Allowed {
        file: "jj/write_tests.rs",
        pattern: "\"clean\"",
        count: 1,
        callers: &[],
        justification: "test-only: names git's setting filter.<name>.clean in a \
            fixture repository's config; no git clean is run.",
    },
    Allowed {
        file: "jj/checkout/tests.rs",
        pattern: "\"stash\"",
        count: 1,
        callers: &[],
        justification: "test-only: `stash create` in a fixture repository the test \
            made, which writes a commit and changes no file.",
    },
    Allowed {
        file: "jj/checkout/whole.rs",
        pattern: "remove_file",
        count: 6,
        callers: &[],
        justification: "a checkout's file, under the store's lock and after the note \
            that says what each file held. (1) to (4) one deletion, its \
            wrapper and the wrapper's two callers, never a directory and \
            never through a link: write_files, for a path the write leaves \
            without a file; and leave, for a path where git's merge stops \
            and leaves none, which holds only what jj's check_out wrote \
            there a moment before, every side of it kept in the index \
            stages and the commits. An untracked or ignored file of a \
            person's at such a path refuses the write before any file is \
            written, as the test a_file_at_a_path_both_sides_renamed_away_\
            is_left_where_it_stands holds for a merge, a copy and a replay; \
            which line does it is not named here, since taking out the \
            unmerged paths of Write::in_the_way and the skipped-files check \
            after check_out, alone and together, left that test green. (5) and (6) a link, or what stands where a link \
            goes, about to be written again with what the write gives it.",
    },
    Allowed {
        file: "jj/present/converting.rs",
        pattern: "remove_dir_all",
        count: 4,
        callers: &[],
        justification: "a directory of rwv's own inside `.jj`, holding files it \
            converted before the write that puts them in place, never a \
            file of the user's: (1) once that write is done; (2), (3) \
            and (4) what a killed move, a killed repair or a killed \
            create left there, before the next makes its own ready. \
            Repairs::ready_in, the fourth, takes the directory's name, \
            which its callers give as a constant of rwv's.",
    },
    Allowed {
        file: "jj/present/stops.rs",
        pattern: "remove_dir_all",
        count: 2,
        callers: &[],
        justification: "git's own stop directories in the checkout's git dir, never a \
            file of the user's: (1) sequencer, about to be written anew \
            for a copy that stops; (2) each of the names git keeps a \
            stopped operation under, once that operation is ended or taken \
            back. A write that fails puts them back from its copy.",
    },
    Allowed {
        file: "jj/present/stops.rs",
        pattern: "remove_file",
        count: 2,
        callers: &[],
        justification: "git's own stop files in the checkout's git dir: (1) \
            CHERRY_PICK_HEAD and MERGE_MSG once the stopped commit is \
            copied, as git's commit does; (2) each of the names git keeps \
            a stopped operation under, as for the directories above.",
    },
    Allowed {
        file: "jj/making.rs",
        pattern: "remove_dir_all",
        count: 1,
        callers: &[],
        justification: "failed: the registration directory of a checkout whose \
            create just failed in this call, only where nothing but `.git` \
            and `.jj` stands in the checkout, its index names no path, and \
            HEAD and its log are as git registered them, and only once the \
            checkout's directory went to the trash. Anything else there \
            leaves both, with rwv's words on the lock.",
    },
    Allowed {
        file: "jj/making.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "Making::end: the `locked` file of a registration, never a \
            file of the checkout's. Every caller holds a Making, which only \
            Making::of gives for a file that is there, and only where all of \
            it is rwv's own words of a create: a lock with any other reason \
            is a person's and is never read as one.",
    },
    Allowed {
        file: "jj/store.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "rename_refs: the reflog file this same call copied to the new \
            branch's name a few lines before, and only where the move that \
            follows failed and the new name has no tip. The old branch's \
            log is read and never removed, and rename_branch has refused a \
            new name that already holds a tip before it calls this, so no \
            existing branch's log is the one removed.",
    },
    Allowed {
        file: "jj/store.rs",
        pattern: "remove_dir_all",
        count: 2,
        callers: &[("drop_gone_registration", 2)],
        justification: "(1) drop_gone_registration, called by the repair of a \
            gone registration and by recover, for a create cut short whose \
            checkout is gone: the registration directory of a linked checkout \
            whose working directory is gone, which it reads itself for either \
            caller, never the store's own and never one a `locked` file \
            marks, but where that file holds rwv's own words of a create and \
            the process they name is gone; what stands in it is the \
            registration (HEAD, index, rwv's records), the files of the \
            checkout went with its directory, and git's worktree remove \
            drops the same for the same callers. (2) remove_checkout: the \
            private git directory of a checkout whose working directory \
            already went to the trash, refused where it is the store's \
            own, where its registration is not that checkout's and where \
            it is locked; what the checkout held that no branch does, its \
            edits and an unreached detached HEAD, was kept as a restore \
            point first, whose tip the logged removal carries.",
    },
    Allowed {
        file: "jj/records.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "release: one op record file, rwv's own note of what a step \
            did. Asked to keep what is unreached, it first keeps as a \
            restore point each commit the record names that no branch or \
            remote-tracking branch reaches; the commits themselves are \
            never removed, only the note that names them.",
    },
    Allowed {
        file: "jj/present/converting.rs",
        pattern: "remove_file",
        count: 2,
        callers: &[],
        justification: "(1) Repairs::make: the ready copy in rwv's own directory inside \
            `.jj`, which a rename onto another name of the same file \
            leaves beside it; the file itself stands under its own name. \
            (2) let_the_clock_step: `.jj/rwv-clock`, the empty probe \
            file the same call wrote a few lines before; nothing of a \
            person's is at that name.",
    },
    Allowed {
        file: "jj/present/converting/spelling.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "make_way: an untracked file that stands where the target tree \
            writes the same file under another spelling, only where the \
            file as git would store it is the blob the target holds for \
            that path, so the write puts the same bytes back at once; any \
            other file in the way is left and the write reports it, and \
            the file's bytes are in the store before it goes.",
    },
    Allowed {
        file: "jj/blobs_tests.rs",
        pattern: "remove_file",
        count: 2,
        callers: &[],
        justification: "test-only: removes a file of the fixture checkout, and a \
            stored object of the fixture to make a missing one, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/checkout/tests.rs",
        pattern: "\"--hard\"",
        count: 2,
        callers: &[],
        justification: "test-only: resets the fixture checkout, in a repository the \
            test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
    Allowed {
        file: "jj/checkout/tests.rs",
        pattern: "\"checkout\"",
        count: 3,
        callers: &[],
        justification: "test-only: switches or restores files of the fixture checkout. \
            in a repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/checkout/tests.rs",
        pattern: "\"update-ref\"",
        count: 5,
        callers: &[],
        justification: "test-only: moves and deletes branch refs of the fixture, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/checkout/tests.rs",
        pattern: "remove_dir_all",
        count: 2,
        callers: &[],
        justification: "test-only: removes directories of the fixture checkouts, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/checkout/tests.rs",
        pattern: "remove_file",
        count: 8,
        callers: &[],
        justification: "test-only: removes files of the fixture checkouts, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/converting_tests.rs",
        pattern: "\"checkout\"",
        count: 3,
        callers: &[],
        justification: "test-only: detaches the fixture checkout, in a repository the \
            test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
    Allowed {
        file: "jj/converting_tests.rs",
        pattern: "\"clean\"",
        count: 1,
        callers: &[],
        justification: "test-only: names git's setting filter.<name>.clean in the \
            fixture's config; no git clean is run, in a repository the \
            test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
    Allowed {
        file: "jj/converting_tests.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "test-only: removes a mark file the test wrote, in a repository \
            the test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
    Allowed {
        file: "jj/integrate/beside_git_tests.rs",
        pattern: "\"checkout\"",
        count: 1,
        callers: &[],
        justification: "test-only: takes one side of a conflict in the fixture, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/integrate/carried_tests.rs",
        pattern: "\"checkout\"",
        count: 6,
        callers: &[],
        justification: "test-only: stands on the next stack to carry, side to merge or \
            branch for jj to move, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/integrate/carried_tests.rs",
        pattern: "\"clean\"",
        count: 1,
        callers: &[],
        justification: "test-only: takes away what the last deed left untracked, in a repository the test made in its \
            own temporary directory; nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/integrate/carried_tests.rs",
        pattern: "remove_dir_all",
        count: 1,
        callers: &[],
        justification: "test-only: puts an edit where a folder of the fixture stands, in a repository the test made in its \
            own temporary directory; nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/integrate/carried_tests.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "test-only: puts an edit where a file of the fixture stands, in a repository the test made in its \
            own temporary directory; nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/integrate/replay_tests.rs",
        pattern: "\"--hard\"",
        count: 2,
        callers: &[],
        justification: "test-only: resets the fixture checkout, in a repository the \
            test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
    Allowed {
        file: "jj/integrate/replay_tests.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "test-only: removes a file of the fixture checkout, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/integrate/stops_beside_git_tests.rs",
        pattern: "\"--hard\"",
        count: 3,
        callers: &[],
        justification: "test-only: cancels a stop of the fixture or resets it, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/integrate/stops_beside_git_tests.rs",
        pattern: "remove_file",
        count: 4,
        callers: &[],
        justification: "test-only: removes files of the fixture checkouts and a mark \
            the test names, in a repository the test made in its own \
            temporary directory; nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/integrate/tests.rs",
        pattern: "\"update-ref\"",
        count: 6,
        callers: &[],
        justification: "test-only: moves and deletes the fixture's main, and makes the \
            main and side of a fixture whose merges have two bases, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/integrate/tests.rs",
        pattern: "\"--hard\"",
        count: 2,
        callers: &[],
        justification: "test-only: resets the fixture between two runs of the move \
            it judges, and checks out the files of the merges the criss-cross \
            fixture made, in a repository the test made in its own temporary \
            directory; nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/integrate/tests.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "test-only: removes a file of the criss-cross fixture while it \
            builds the commits the test judges, where a file that is not \
            there is no error, in a repository the test made in its own \
            temporary directory; nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/integrate/several_bases_tests.rs",
        pattern: "\"--hard\"",
        count: 1,
        callers: &[],
        justification: "test-only: checks a commit out in a fresh repository the test \
            made in its own temporary directory, which borrows the objects of \
            another by alternates and holds no file of anyone's before; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/integrate/tests.rs",
        pattern: "remove_dir_all",
        count: 2,
        callers: &[],
        justification: "test-only: removes a directory of the fixture checkout and the \
            logs of git's moves, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/listed_tests.rs",
        pattern: "\"--hard\"",
        count: 2,
        callers: &[],
        justification: "test-only: resets the fixture, in a repository the test made \
            in its own temporary directory; nothing of a person's can \
            stand there.",
    },
    Allowed {
        file: "jj/listed_tests.rs",
        pattern: "\"-D\"",
        count: 1,
        callers: &[],
        justification: "test-only: deletes a branch of the fixture, in a repository \
            the test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
    Allowed {
        file: "jj/listed_tests.rs",
        pattern: "\"update-ref\"",
        count: 1,
        callers: &[],
        justification: "test-only: makes a log ref in the fixture, in a repository the \
            test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
    Allowed {
        file: "jj/listed_tests.rs",
        pattern: "remove_dir_all",
        count: 2,
        callers: &[],
        justification: "test-only: removes the fixture's `.jj` and a second checkout \
            the test made, in a repository the test made in its own \
            temporary directory; nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/moved_elsewhere_tests.rs",
        pattern: "\"checkout\"",
        count: 2,
        callers: &[],
        justification: "test-only: detaches a fixture checkout, in a repository the \
            test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
    Allowed {
        file: "jj/moved_elsewhere_tests.rs",
        pattern: "\"stash\"",
        count: 1,
        callers: &[],
        justification: "test-only: stashes edits the test made in the fixture, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/names_tests.rs",
        pattern: "\"checkout\"",
        count: 3,
        callers: &[],
        justification: "test-only: switches branches of the fixture, in a repository \
            the test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
    Allowed {
        file: "jj/names_tests.rs",
        pattern: "\"update-ref\"",
        count: 2,
        callers: &[],
        justification: "test-only: moves branch refs of the fixture, in a repository \
            the test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
    Allowed {
        file: "jj/names_tests.rs",
        pattern: "remove_dir_all",
        count: 1,
        callers: &[],
        justification: "test-only: removes a probe directory the test made, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/names_tests.rs",
        pattern: "remove_file",
        count: 3,
        callers: &[],
        justification: "test-only: removes files of the fixture checkout, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/other_versions_tests.rs",
        pattern: "\"-D\"",
        count: 1,
        callers: &[],
        justification: "test-only: deletes a branch of the fixture, in a repository \
            the test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
    Allowed {
        file: "jj/other_versions_tests.rs",
        pattern: "\"checkout\"",
        count: 1,
        callers: &[],
        justification: "test-only: detaches the fixture checkout, in a repository the \
            test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
    Allowed {
        file: "jj/other_versions_tests.rs",
        pattern: "\"update-ref\"",
        count: 1,
        callers: &[],
        justification: "test-only: moves a ref of the fixture, in a repository the \
            test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
    Allowed {
        file: "jj/pointer_tests.rs",
        pattern: "remove_dir_all",
        count: 1,
        callers: &[],
        justification: "test-only: removes a directory of the fixture, in a repository \
            the test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
    Allowed {
        file: "jj/refit_tests.rs",
        pattern: "\"update-ref\"",
        count: 1,
        callers: &[],
        justification: "test-only: deletes a ref of the fixture, in a repository the \
            test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
    Allowed {
        file: "jj/refit_tests.rs",
        pattern: "remove_dir_all",
        count: 2,
        callers: &[],
        justification: "test-only: removes the fixture's home and its `.git` to make a \
            store that is gone, in a repository the test made in its own \
            temporary directory; nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/set_aside_tests.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "test-only: removes links the fixture holds, in a repository \
            the test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
    Allowed {
        file: "jj/sparse_tests.rs",
        pattern: "\"--hard\"",
        count: 2,
        callers: &[],
        justification: "test-only: resets the fixture's twin, in a repository the test \
            made in its own temporary directory; nothing of a person's can \
            stand there.",
    },
    Allowed {
        file: "jj/sparse_tests.rs",
        pattern: "\"checkout\"",
        count: 3,
        callers: &[],
        justification: "test-only: detaches the twin and restores files of the \
            fixture, in a repository the test made in its own temporary \
            directory; nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/sparse_tests.rs",
        pattern: "\"update-ref\"",
        count: 1,
        callers: &[],
        justification: "test-only: moves a ref of the fixture, in a repository the \
            test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
    Allowed {
        file: "jj/sparse_tests.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "test-only: removes a file of the fixture checkout, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/gits_encodings_tests.rs",
        pattern: "\"checkout\"",
        count: 4,
        callers: &[],
        justification: "test-only: puts the fixture at a commit, or its files back as git writes \
            them, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/gits_encodings_tests.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "test-only: removes a file of the fixture for git to write it anew, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/placing_tests.rs",
        pattern: "\"--hard\"",
        count: 1,
        callers: &[],
        justification: "test-only: puts the fixture back before a commit it just made, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/placing_tests.rs",
        pattern: "remove_file",
        count: 2,
        callers: &[],
        justification: "test-only: removes a placed file to write another there, as an editor \
            that saves by a rename does, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/whole_trees_tests.rs",
        pattern: "\"update-ref\"",
        count: 1,
        callers: &[],
        justification: "test-only: moves a branch of the fixture under its checkout, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/whole_trees_tests.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "test-only: removes the fixture's index for git to make it anew, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/store_tests.rs",
        pattern: "\"update-ref\"",
        count: 5,
        callers: &[],
        justification: "test-only: makes, moves and deletes refs of the fixture store. \
            in a repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/store_tests.rs",
        pattern: "remove_dir_all",
        count: 1,
        callers: &[],
        justification: "test-only: removes a checkout directory of the fixture, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/store_tests.rs",
        pattern: "remove_file",
        count: 3,
        callers: &[],
        justification: "test-only: removes files and a log file of the fixture, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/unconverted_tests.rs",
        pattern: "\"update-ref\"",
        count: 1,
        callers: &[],
        justification: "test-only: makes a branch of the fixture, in a repository the \
            test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
    Allowed {
        file: "jj/unsupported_tests.rs",
        pattern: "\"update-ref\"",
        count: 3,
        callers: &[],
        justification: "test-only: makes and moves branch refs of the fixture, in a \
            repository the test made in its own temporary directory; \
            nothing of a person's can stand there.",
    },
    Allowed {
        file: "jj/unsupported_tests.rs",
        pattern: "remove_file",
        count: 1,
        callers: &[],
        justification: "test-only: removes the fixture's index, in a repository the \
            test made in its own temporary directory; nothing of a \
            person's can stand there.",
    },
];

// Not built on tests/common/src_scan.rs: that scanner skips every
// #[cfg(test)]-gated item alike, but scan() below must keep reading inside
// one that is not a module (a real hook, like go_work.rs's test-only PATH
// override) and stop only at a #[cfg(test)] mod (a fixture) — a distinction
// the shared scanner does not draw.
fn src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read src dir").flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Whether the next item in `rest` (skipping blank and comment lines) opens
/// an inline module BODY — i.e. whether the `#[cfg(test)]` just seen starts a
/// test region in this file.
///
/// The brace is what separates a region from a declaration. `mod <name>;`
/// gates a whole other file and opens nothing here, so reading it as a
/// boundary would put every line below it outside the scan.
fn next_item_opens_a_module_body(rest: &[&str]) -> bool {
    for line in rest {
        let t = line.trim_start();
        if t.is_empty() || t.starts_with("//") || t.starts_with("#[") {
            continue;
        }
        let Some((before_mod, after_mod)) = t.split_once("mod ") else {
            return false;
        };
        if !before_mod.split_whitespace().all(|w| w.starts_with("pub")) {
            return false;
        }
        return after_mod
            .trim_start()
            .trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_')
            .trim_start()
            .starts_with('{');
    }
    false
}

/// The lines of one source file this audit reads, left-trimmed: comment
/// lines dropped, and everything from an in-file test module onwards cut.
///
/// **Test modules are not call sites.** A `#[cfg(test)] mod` inside `src/`
/// is test code that happens to live next to what it tests, and its
/// fixtures legitimately run `git checkout` / `git branch -D` to build the
/// states the product code is asserted against. Counting them would force
/// every fixture into the allowlist alongside the sites it exists to test,
/// which is noise in exactly the place this file is trying to keep sharp.
///
/// The exclusion relies on the convention this crate follows everywhere: a
/// `#[cfg(test)] mod` body is the last item in its file, so scanning stops
/// at the first one. `#[cfg(test)]` on anything that opens no body — a
/// test-only hook like `integrations/go_work.rs`'s PATH override, or the
/// `mod <name>;` declaration `vcs.rs` gates its stub impl with — does not
/// stop the scan. Product code placed *after* a test module would go
/// unscanned — don't do that.
fn scanned_lines(text: &str) -> Vec<&str> {
    let lines: Vec<&str> = text.lines().collect();
    let mut kept = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("#[cfg(test)]") && next_item_opens_a_module_body(&lines[i + 1..]) {
            break;
        }
        if trimmed.starts_with("//") {
            continue;
        }
        kept.push(trimmed);
    }
    kept
}

/// Count pattern hits per (relative file, pattern).
fn scan() -> BTreeMap<(String, &'static str), usize> {
    let src = src_dir();
    let mut files = Vec::new();
    rust_files(&src, &mut files);

    let mut counts: BTreeMap<(String, &'static str), usize> = BTreeMap::new();
    for file in files {
        let rel = file
            .strip_prefix(&src)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let text = std::fs::read_to_string(&file).expect("read source file");
        for trimmed in scanned_lines(&text) {
            for &pattern in TRACKED.iter().chain(FORBIDDEN) {
                if trimmed.contains(pattern) {
                    *counts.entry((rel.clone(), pattern)).or_insert(0) += 1;
                }
            }
        }
    }
    counts
}

/// Call sites of `name` on one already-trimmed source line: the bare name at
/// identifier boundaries, immediately followed by `(`.
///
/// That paren is what separates a call from a name quoted in a string, which
/// is followed by its closing quote; the `fn` before it is what separates a
/// call from the trait declaration, the impl, and the `vcs/testing.rs` stub.
fn calls_to(line: &str, name: &str) -> usize {
    let mut found = 0;
    let mut from = 0;
    while let Some(rel) = line[from..].find(name) {
        let at = from + rel;
        let before = &line[..at];
        let after = &line[at + name.len()..];
        let head = before.trim_end();
        let declares = head.strip_suffix("fn").is_some_and(|preceding| {
            !preceding.ends_with(|c: char| c.is_alphanumeric() || c == '_')
        });
        if after.starts_with('(')
            && !before.ends_with(|c: char| c.is_alphanumeric() || c == '_')
            && !declares
        {
            found += 1;
        }
        from = at + name.len();
    }
    found
}

/// Call sites in `src/` of every wrapper the allowlist names a caller count
/// for, keyed by wrapper name. Repo-wide, not per file: a destructive
/// wrapper's callers live wherever the verbs that reach it do.
fn scan_wrapper_callers() -> BTreeMap<&'static str, usize> {
    let names: BTreeSet<&'static str> = ALLOWLIST
        .iter()
        .flat_map(|a| a.callers.iter().map(|&(name, _)| name))
        .collect();

    let src = src_dir();
    let mut files = Vec::new();
    rust_files(&src, &mut files);

    let mut counts: BTreeMap<&'static str, usize> = names.iter().map(|&n| (n, 0)).collect();
    for file in files {
        let text = std::fs::read_to_string(&file).expect("read source file");
        for trimmed in scanned_lines(&text) {
            for (&name, found) in counts.iter_mut() {
                *found += calls_to(trimmed, name);
            }
        }
    }
    counts
}

#[test]
fn destructive_call_sites_match_audited_allowlist() {
    let actual = scan();

    let mut expected: BTreeMap<(String, &'static str), (usize, &'static str)> = BTreeMap::new();
    for a in ALLOWLIST {
        let prev = expected.insert((a.file.to_string(), a.pattern), (a.count, a.justification));
        assert!(
            prev.is_none(),
            "duplicate allowlist entry for ({}, {})",
            a.file,
            a.pattern
        );
    }

    let mut problems: Vec<String> = Vec::new();

    for ((file, pattern), &count) in &actual {
        if FORBIDDEN.contains(pattern) {
            problems.push(format!(
                "FORBIDDEN pattern {pattern} appears {count}x in src/{file} — this \
                 destruction vector has no audited use; remove it or promote it to \
                 TRACKED with an audited allowlist entry"
            ));
            continue;
        }
        match expected.get(&(file.clone(), *pattern)) {
            Some(&(want, _)) if want == count => {}
            Some(&(want, justification)) => problems.push(format!(
                "src/{file}: {pattern} found {count}x, allowlist says {want} — a \
                 destructive call site was added or removed; audit it against the \
                 policy in this file's header and update the allowlist.\n    \
                 existing sites: {justification}"
            )),
            None => problems.push(format!(
                "src/{file}: {pattern} found {count}x but has no allowlist entry — \
                 audit the new site (named-precondition-or-refuse, or an informed \
                 named override) and add an entry with the justification"
            )),
        }
    }

    for ((file, pattern), &(want, _)) in &expected {
        if !actual.contains_key(&(file.clone(), *pattern)) {
            problems.push(format!(
                "src/{file}: {pattern} expected {want}x but found none — if the \
                 site moved or was removed, update the allowlist so it stays \
                 accurate"
            ));
        }
    }

    assert!(
        problems.is_empty(),
        "destructive-op inventory drifted from the audited allowlist:\n  {}\n",
        problems.join("\n  ")
    );
}

/// Callers of the destructive wrappers whose justifications enumerate them.
///
/// The inventory above counts LITERALS, so a new caller of an
/// already-counted site is invisible to it: no literal moved, the count
/// still matches, and the justification's enumeration silently goes false —
/// while the caller itself is a fresh route into the destructive operation,
/// reaching it under conditions that enumeration never considered.
///
/// Scope: the same lines as the inventory — every `.rs` file under `src/`,
/// comment lines skipped, in-file test module bodies cut — and within them a
/// bare wrapper name at identifier boundaries followed by `(`. Invisible to
/// it: a route that reaches the wrapper under some other name, one a macro
/// expands to, and any caller inside a test module. Entries whose
/// justification rests on a type gate name no wrapper here and are measured
/// by nothing — deliberately, since the gate is what survives a new caller.
#[test]
fn enumerated_wrapper_callers_match_audited_counts() {
    let actual = scan_wrapper_callers();
    assert!(
        !actual.is_empty(),
        "no allowlist entry enumerates callers — this test asserts on nothing"
    );

    let mut problems: Vec<String> = Vec::new();
    for a in ALLOWLIST {
        for &(name, want) in a.callers {
            let found = actual[name];
            if found != want {
                problems.push(format!(
                    "src/{}: {} — {name} has {found} call sites in src/, this entry's \
                     justification accounts for {want}. A caller is a route into the \
                     destructive operation, so audit the new one against the policy in \
                     this file's header before extending the count.\n    \
                     audited callers: {}",
                    a.file, a.pattern, a.justification
                ));
            }
        }
    }

    assert!(
        problems.is_empty(),
        "destructive-wrapper callers drifted from the audited justifications:\n  {}\n",
        problems.join("\n  ")
    );
}

/// Both passes read `src/vcs.rs` below the `mod <name>;` it gates its stub
/// impl with.
///
/// That declaration sits in the file's first twenty lines, so reading it as
/// a test-module boundary would cut the scan there and put the whole typed
/// VCS seam outside every count in this file — the trait the destructive
/// wrappers are declared on.
#[test]
fn the_scan_reads_past_a_test_module_declaration() {
    let text = std::fs::read_to_string(src_dir().join("vcs.rs")).expect("read src/vcs.rs");
    assert!(
        scanned_lines(&text)
            .iter()
            .any(|l| l.starts_with("pub trait Vcs")),
        "src/vcs.rs was cut short of `pub trait Vcs`: a `#[cfg(test)] mod <name>;` \
         gates another file and opens no region here — the brace is what starts one"
    );
}
