//! Consent tokens.
//!
//! This is the CLI layer's flag module, and it is the *only* place that can
//! construct the tokens it defines. Not by convention — there is no route a
//! reviewer has to watch for. Two compiler-checked seals, one per construction
//! route a token has:
//!
//!  1. The tuple literal. Each struct's field is unnamed and unmarked
//!     (private), and Rust resolves field privacy against the *declaring
//!     module*, not the call site — so `DiscardUnlandedConsent(())` cannot be written
//!     from any other module, in this crate or any other. Pinned per token, by
//!     error code, in `tests/source/branch_model_compile_fail_test.rs` and
//!     `tests/source/workweave_consent_compile_fail_test.rs`.
//!
//!  2. The minting function. `from_flag` is `pub(in crate::cli)`: visible to
//!     this module tree and nowhere else. The only other member of the tree
//!     is `cli::dispatch`, which is where a parsed flag exists to mint from.
//!     `vcs.rs` — which must only ever *receive* a token, never mint one —
//!     cannot call it: `DiscardUnlandedConsent::from_flag(true)` there is E0624,
//!     `associated function is private`. Within dispatch every mint sits in
//!     `run`, which reads argv and takes no arguments, so no caller of the
//!     library picks the flag a token is minted from. No visibility rule can
//!     say that; `tests/source/consent_minted_from_argv_test.rs` holds it.
//!
//! Seal 2 is why dispatch lives in `cli::dispatch` rather than in `main.rs`.
//! A `[[bin]]` target is a *separate crate* from this `[lib]`, so a minting
//! caller out there can only reach a `pub` constructor — and a `pub fn`
//! returning the token is a second construction route reachable from every
//! module of this crate — exactly the reach these seals exist to deny. The
//! narrowest visibility that admits an out-of-crate caller is `pub`; the
//! narrowest that admits `cli::dispatch` is `pub(in crate::cli)`.
//!
//! `granted()` — the unconditional mint, which checks nothing — is
//! `#[cfg(test)]`, and exists only on the tokens some in-crate fixture
//! actually needs one for. It is absent from the build of the library that
//! the binary and the integration tests link against, so in-crate fixtures
//! can still build a token while product code has no unconditional mint to
//! reach for at all.
//!
//! House rule: escape hatches are named for the precondition they waive,
//! never a bare `--force`.

use crate::manifest::{OverwriteOperand, ProjectName, RepoOperand};
use crate::vcs::ResolvedRevisionId;

/// Proof that the operator consented to deleting a branch whose commits have
/// not landed, after a restore point. Minted from `--discard-unlanded`.
///
/// `Copy`: see [`DiscardUnlandedConsent`]'s doc comment.
#[derive(Debug, Clone, Copy)]
pub struct DiscardUnlandedConsent(());

impl DiscardUnlandedConsent {
    /// Mint unconditionally. `#[cfg(test)]`: see
    /// [`DiscardUnlandedConsent::granted`]'s doc comment.
    #[cfg(test)]
    pub(crate) fn granted() -> Self {
        Self(())
    }

    /// Mint from the parsed `--discard-unlanded` value: `Some`
    /// iff the operator passed it. `pub(in crate::cli)`: see
    /// [`DiscardUnlandedConsent::from_flag`]'s doc comment.
    pub(in crate::cli) fn from_flag(discard_unlanded: bool) -> Option<Self> {
        discard_unlanded.then_some(Self(()))
    }
}

/// Proof that the operator consented to `rwv push` replacing the push branch
/// of the repos named here, discarding the remote history the pushed tip does
/// not contain. Minted from `--overwrite`, one occurrence per repo.
///
/// It carries data, because the loss is
/// per repo: a flag that named no repo, or all of them, would answer for
/// repos the operator never looked at.
#[derive(Debug, Clone, Default)]
pub struct OverwriteConsent(std::collections::BTreeSet<OverwriteOperand>);

impl OverwriteConsent {
    /// Mint unconditionally. `#[cfg(test)]`: see
    /// [`DiscardUnlandedConsent::granted`]'s doc comment.
    #[cfg(test)]
    pub(crate) fn granted(repo: RepoOperand) -> Self {
        Self(std::iter::once(OverwriteOperand { repo, tip: None }).collect())
    }

    /// Mint from the parsed `--overwrite` values, one per occurrence of the
    /// flag. `pub(in crate::cli)`: see [`DiscardUnlandedConsent::from_flag`]'s
    /// doc comment.
    pub(in crate::cli) fn from_flag(overwrite: &[OverwriteOperand]) -> Self {
        Self(overwrite.iter().cloned().collect())
    }

    /// The repos the operator named.
    pub fn named(&self) -> impl Iterator<Item = &RepoOperand> {
        self.0.iter().map(|word| &word.repo)
    }

    /// Each value of the flag, as given.
    pub fn words(&self) -> impl Iterator<Item = &OverwriteOperand> {
        self.0.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The lease that lets a push replace `repo`'s push branch while it
    /// still holds `expected`: where the operator named `repo` at that commit,
    /// or named it bare and `once_held`, the local branch having held it.
    pub fn lease(
        &self,
        repo: &RepoOperand,
        expected: ResolvedRevisionId,
        once_held: bool,
    ) -> Option<Lease> {
        self.words()
            .filter(|word| word.repo == *repo)
            .any(|word| match &word.tip {
                Some(tip) => expected.id().as_str().starts_with(tip.as_str()),
                None => once_held,
            })
            .then_some(Lease { expected })
    }
}

/// Permission to replace one push branch, provided it still holds the tip it
/// was read at. Minted only by [`OverwriteConsent::lease`].
#[derive(Debug, Clone)]
pub struct Lease {
    expected: ResolvedRevisionId,
}

impl Lease {
    /// The tip the push branch must still hold for the replacement to land.
    pub fn expected(&self) -> &ResolvedRevisionId {
        &self.expected
    }
}

/// Proof that the operator consented to losing uncommitted changes in a
/// workweave being deleted. Minted from `--discard-uncommitted`.
///
/// `Copy`: see [`DiscardUnlandedConsent`]'s doc comment.
#[derive(Debug, Clone, Copy)]
pub struct DiscardUncommittedConsent(());

impl DiscardUncommittedConsent {
    /// Mint from the parsed `--discard-uncommitted` value: `Some` iff the
    /// operator passed it. `pub(in crate::cli)`: see
    /// [`DiscardUnlandedConsent::from_flag`]'s doc comment.
    pub(in crate::cli) fn from_flag(discard_uncommitted: bool) -> Option<Self> {
        discard_uncommitted.then_some(Self(()))
    }
}

/// Proof that the operator consented to removing stores with what no remote
/// is confirmed to hold. Minted from `--discard-unpublished`.
///
/// `Copy`: see [`DiscardUnlandedConsent`]'s doc comment.
#[derive(Debug, Clone, Copy)]
pub struct DiscardUnpublishedConsent(());

impl DiscardUnpublishedConsent {
    /// Mint unconditionally. `#[cfg(test)]`: see
    /// [`DiscardUnlandedConsent::granted`]'s doc comment.
    #[cfg(test)]
    pub(crate) fn granted() -> Self {
        Self(())
    }

    /// Mint from the parsed `--discard-unpublished` value: `Some` iff the
    /// operator passed it. `pub(in crate::cli)`: see
    /// [`DiscardUnlandedConsent::from_flag`]'s doc comment.
    pub(in crate::cli) fn from_flag(discard_unpublished: bool) -> Option<Self> {
        discard_unpublished.then_some(Self(()))
    }
}

/// Proof that the operator consented to deleting the entries of a workweave's
/// root that nothing declares disposable. Minted from `--discard-unrecognized`.
///
/// `Copy`: see [`DiscardUnlandedConsent`]'s doc comment.
#[derive(Debug, Clone, Copy)]
pub struct DiscardUnrecognizedConsent(());

impl DiscardUnrecognizedConsent {
    /// Mint from the parsed `--discard-unrecognized` value: `Some` iff the
    /// operator passed it. `pub(in crate::cli)`: see
    /// [`DiscardUnlandedConsent::from_flag`]'s doc comment.
    pub(in crate::cli) fn from_flag(discard_unrecognized: bool) -> Option<Self> {
        discard_unrecognized.then_some(Self(()))
    }
}

/// The checkouts or claim paths an operator named for a consent that is a
/// judgment about each one.
#[derive(Debug, Clone, Default)]
pub struct NamedPaths(Vec<crate::path_spelling::CanonicalPath>);

impl NamedPaths {
    fn of(dirs: Vec<std::path::PathBuf>) -> Self {
        Self(
            dirs.iter()
                .map(|dir| crate::path_spelling::CanonicalPath::of(dir))
                .collect(),
        )
    }

    /// Whether the operator named `dir`.
    pub fn names(&self, dir: &std::path::Path) -> bool {
        self.0
            .contains(&crate::path_spelling::CanonicalPath::of(dir))
    }

    /// The named paths none of `reported` is.
    pub fn unreported<'a>(
        &self,
        reported: impl IntoIterator<Item = &'a std::path::Path>,
    ) -> Vec<&std::path::Path> {
        let reported: std::collections::HashSet<_> = reported
            .into_iter()
            .map(crate::path_spelling::CanonicalPath::of)
            .collect();
        self.0
            .iter()
            .filter(|named| !reported.contains(*named))
            .map(crate::path_spelling::CanonicalPath::as_path)
            .collect()
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Proof that the operator consented to giving up the pinned commits that are
/// in no clone of each named workweave member, relinking its checkout onto
/// the workweave's branch created at the canonical clone's HEAD. Minted from
/// `--abandon-lost-pins <CHECKOUT>`.
#[derive(Debug, Clone)]
pub struct AbandonLostPinsConsent(NamedPaths);

impl AbandonLostPinsConsent {
    /// Mint from the parsed `--abandon-lost-pins` values: `Some` iff the
    /// operator named a checkout. `pub(in crate::cli)`: see
    /// [`DiscardUnlandedConsent::from_flag`]'s doc comment.
    pub(in crate::cli) fn from_checkouts(checkouts: Vec<std::path::PathBuf>) -> Option<Self> {
        let named = NamedPaths::of(checkouts);
        (!named.is_empty()).then_some(Self(named))
    }

    pub fn checkouts(&self) -> &NamedPaths {
        &self.0
    }
}

/// Proof that the operator consented to `rwv restore-point drop` dropping a restore point
/// that is the only home of a version rwv kept for them. Minted from
/// `--dropping-kept-versions`.
///
/// `Copy`: see [`DiscardUnlandedConsent`]'s doc comment.
#[derive(Debug, Clone, Copy)]
pub struct DroppingKeptVersionsConsent(());

impl DroppingKeptVersionsConsent {
    #[cfg(test)]
    pub(crate) fn granted() -> Self {
        Self(())
    }

    /// Mint from the parsed `--dropping-kept-versions` value: `Some` iff the
    /// operator passed it.
    pub(in crate::cli) fn from_flag(dropping: bool) -> Option<Self> {
        dropping.then_some(Self(()))
    }
}

/// Proof that the operator consented to `rwv doctor --fix` resolving the
/// edited drift of the named checkouts: merging the edits onto the branch's
/// moved tip, writing the merged files over the working copy once it is kept
/// as a restore point, or setting them aside, each file both the move and an
/// edit changed taking the moved tip's content once the working copy and
/// index are kept as a restore point, the restore point then the only place
/// the edit is held. Minted from `--merge-edited-drift <CHECKOUT>` and
/// `--set-aside-edited-drift <CHECKOUT>`.
#[derive(Debug, Clone, Default)]
pub struct EditedDriftConsents {
    merge: NamedPaths,
    set_aside: NamedPaths,
}

impl EditedDriftConsents {
    /// Mint from the parsed flags: `Err` names a checkout both asked for,
    /// which are two contradictory requests.
    /// `pub(in crate::cli)`: see [`DiscardUnlandedConsent::from_flag`]'s doc
    /// comment.
    pub(in crate::cli) fn from_checkouts(
        merge: Vec<std::path::PathBuf>,
        set_aside: Vec<std::path::PathBuf>,
    ) -> Result<Self, std::path::PathBuf> {
        let merge = NamedPaths::of(merge);
        let set_aside = NamedPaths::of(set_aside);
        match set_aside.0.iter().find(|dir| merge.names(dir.as_path())) {
            Some(both) => Err(both.as_path().to_path_buf()),
            None => Ok(Self { merge, set_aside }),
        }
    }

    /// How the operator consented to resolve the edited drift of the
    /// checkout at `dir`, if they named it.
    pub fn resolution_at(&self, dir: &std::path::Path) -> Option<crate::vcs::EditResolution> {
        if self.merge.names(dir) {
            Some(crate::vcs::EditResolution::Merge)
        } else if self.set_aside.names(dir) {
            Some(crate::vcs::EditResolution::SetAside)
        } else {
            None
        }
    }

    pub fn is_empty(&self) -> bool {
        self.merge.is_empty() && self.set_aside.is_empty()
    }

    /// Every checkout named, by either flag.
    pub fn named(&self) -> impl Iterator<Item = (&std::path::Path, crate::vcs::EditResolution)> {
        let merge = self
            .merge
            .0
            .iter()
            .map(|dir| (dir.as_path(), crate::vcs::EditResolution::Merge));
        let set_aside = self
            .set_aside
            .0
            .iter()
            .map(|dir| (dir.as_path(), crate::vcs::EditResolution::SetAside));
        merge.chain(set_aside)
    }
}

/// Proof that the operator consented to `rwv doctor --fix` recording that
/// the files of each named checkout stand on its branch's tip, so each
/// difference from it reads as an edit. Minted from
/// `--take-files-as-edits <CHECKOUT>`.
#[derive(Debug, Clone)]
pub struct TakeFilesAsEditsConsent(NamedPaths);

impl TakeFilesAsEditsConsent {
    /// `pub(in crate::cli)`: see [`DiscardUnlandedConsent::from_flag`]'s doc
    /// comment.
    pub(in crate::cli) fn from_checkouts(checkouts: Vec<std::path::PathBuf>) -> Option<Self> {
        let named = NamedPaths::of(checkouts);
        (!named.is_empty()).then_some(Self(named))
    }

    pub fn checkouts(&self) -> &NamedPaths {
        &self.0
    }
}

/// Proof that the operator consented to ending rwv's own interrupted writes
/// that can no longer be finished, keeping what they leave as restore points.
/// Minted from `--abandon-interrupted`.
#[derive(Debug, Clone, Copy)]
pub struct AbandonInterruptedConsent(());

impl AbandonInterruptedConsent {
    /// `pub(in crate::cli)`: see [`DiscardUnlandedConsent::from_flag`]'s doc
    /// comment.
    pub(in crate::cli) fn from_flag(abandon: bool) -> Option<Self> {
        abandon.then_some(Self(()))
    }
}

/// Proof that the operator consented to `rwv doctor --fix` removing the keys
/// `rwv.toml` does not take, committing only that removal. Minted from
/// `--drop-unknown-keys`.
#[derive(Debug, Clone, Copy)]
pub struct DropUnknownKeysConsent(());

impl DropUnknownKeysConsent {
    /// `pub(in crate::cli)`: see [`DiscardUnlandedConsent::from_flag`]'s doc
    /// comment.
    pub(in crate::cli) fn from_flag(drop: bool) -> Option<Self> {
        drop.then_some(Self(()))
    }
}

/// Proof that the operator consented to `rwv doctor --fix` removing the refs
/// below `refs/rwv/` this rwv did not file, keeping what they point at as
/// restore points. Minted from `--drop-unrecognized-refs`.
#[derive(Debug, Clone, Copy)]
pub struct DropUnrecognizedRefsConsent(());

impl DropUnrecognizedRefsConsent {
    /// `pub(in crate::cli)`: see [`DiscardUnlandedConsent::from_flag`]'s doc
    /// comment.
    pub(in crate::cli) fn from_flag(drop: bool) -> Option<Self> {
        drop.then_some(Self(()))
    }
}

/// What `--fix` may do to a checkout's drift beyond refreshing it, each
/// minted from its flag.
#[derive(Debug, Clone, Default)]
pub struct DriftConsents {
    pub edited: EditedDriftConsents,
    pub take_files_as_edits: Option<TakeFilesAsEditsConsent>,
    pub abandon_interrupted: Option<AbandonInterruptedConsent>,
}

/// Proof that the operator consented to releasing the landing claims and
/// takeover guards `rwv doctor` reports as unreadable, giving up the claim a
/// live landing of another rwv release may hold: those at the named paths,
/// and those on the named target. Minted from `--release-unreadable-claims
/// <PATH>` and `--release-unreadable-claims-on <TARGET>`.
#[derive(Debug, Clone)]
pub struct ReleaseUnreadableClaimsConsent {
    paths: NamedPaths,
    target: Option<String>,
}

impl ReleaseUnreadableClaimsConsent {
    /// Mint from the parsed flags: `Some` iff the operator passed either.
    /// `pub(in crate::cli)`: see [`DiscardUnlandedConsent::from_flag`]'s doc
    /// comment.
    pub(in crate::cli) fn from_values(
        paths: Vec<std::path::PathBuf>,
        on_target: Option<String>,
    ) -> Option<Self> {
        let paths = NamedPaths::of(paths);
        (!paths.is_empty() || on_target.is_some()).then_some(Self {
            paths,
            target: on_target,
        })
    }

    /// Whether `file`, a claim or takeover guard of `project`'s store, is
    /// within what the operator consented to release.
    pub fn admits(&self, file: &std::path::Path, project: Option<&ProjectName>) -> bool {
        self.paths.names(file)
            || self.target.as_ref().is_some_and(|target| {
                project.is_some_and(|project| {
                    crate::landing_claim::is_on_target(file, project, target)
                })
            })
    }

    pub fn paths(&self) -> &NamedPaths {
        &self.paths
    }

    /// The named target, when `file` is not on it or no project is given.
    pub fn target_unreported<'a>(
        &'a self,
        reported: impl IntoIterator<Item = &'a std::path::Path>,
        project: Option<&ProjectName>,
    ) -> Option<&'a str> {
        let target = self.target.as_deref()?;
        let on_target = reported.into_iter().any(|file| {
            project.is_some_and(|project| crate::landing_claim::is_on_target(file, project, target))
        });
        (!on_target).then_some(target)
    }
}

/// Proof that the operator consented to releasing the fetch, workweave-index
/// and owned-digest claim files and checkout holds `rwv doctor` reports as
/// `claim-holder-unreachable` or `checkout-busy other-host` at the named
/// paths, giving up the claim a holder on a host this one cannot reach may
/// still hold. Minted from `--release-unreachable-claims <PATH>`.
#[derive(Debug, Clone)]
pub struct ReleaseUnreachableClaimsConsent(NamedPaths);

impl ReleaseUnreachableClaimsConsent {
    /// Mint from the parsed values: `Some` iff the operator named a path.
    /// `pub(in crate::cli)`: see [`DiscardUnlandedConsent::from_flag`]'s doc
    /// comment.
    pub(in crate::cli) fn from_paths(paths: Vec<std::path::PathBuf>) -> Option<Self> {
        let named = NamedPaths::of(paths);
        (!named.is_empty()).then_some(Self(named))
    }

    pub fn names(&self, path: &std::path::Path) -> bool {
        self.0.names(path)
    }

    pub fn paths(&self) -> &NamedPaths {
        &self.0
    }
}

/// The claim releases the operator consented to, each minted from its flag.
#[derive(Debug, Clone, Default)]
pub struct ClaimReleases {
    pub unreadable: Option<ReleaseUnreadableClaimsConsent>,
    pub unreachable: Option<ReleaseUnreachableClaimsConsent>,
}

impl ClaimReleases {
    /// `pub(in crate::cli)`: see [`DiscardUnlandedConsent::from_flag`]'s doc
    /// comment.
    pub(in crate::cli) fn new(
        unreadable: Option<ReleaseUnreadableClaimsConsent>,
        unreachable: Option<ReleaseUnreachableClaimsConsent>,
    ) -> Self {
        Self {
            unreadable,
            unreachable,
        }
    }
}

/// Proof that the operator consented to discarding the current content of
/// an rwv-attested generated file and regenerating it from the current
/// inputs. Minted from `--regenerate-drifted`.
///
/// `Copy`: see [`DiscardUnlandedConsent`]'s doc comment.
#[derive(Debug, Clone, Copy)]
pub struct RegenerateDriftedConsent(());

impl RegenerateDriftedConsent {
    /// Mint unconditionally. `#[cfg(test)]`: see
    /// [`DiscardUnlandedConsent::granted`]'s doc comment.
    #[cfg(test)]
    pub(crate) fn granted() -> Self {
        Self(())
    }

    /// Mint from the parsed `--regenerate-drifted` value: `Some` iff the
    /// operator passed it. `pub(in crate::cli)`: see
    /// [`DiscardUnlandedConsent::from_flag`]'s doc comment.
    pub(in crate::cli) fn from_flag(regenerate_drifted: bool) -> Option<Self> {
        regenerate_drifted.then_some(Self(()))
    }
}

/// Proof that the operator consented to recording an rwv-attested
/// generated file's current content as the accepted generation. Minted
/// from `--adopt-drifted`.
///
/// `Copy`: see [`DiscardUnlandedConsent`]'s doc comment.
#[derive(Debug, Clone, Copy)]
pub struct AdoptDriftedConsent(());

impl AdoptDriftedConsent {
    /// Mint unconditionally. `#[cfg(test)]`: see
    /// [`DiscardUnlandedConsent::granted`]'s doc comment.
    #[cfg(test)]
    pub(crate) fn granted() -> Self {
        Self(())
    }

    /// Mint from the parsed `--adopt-drifted` value: `Some` iff the
    /// operator passed it. `pub(in crate::cli)`: see
    /// [`DiscardUnlandedConsent::from_flag`]'s doc comment.
    pub(in crate::cli) fn from_flag(adopt_drifted: bool) -> Option<Self> {
        adopt_drifted.then_some(Self(()))
    }
}

/// Proof that the operator consented to removing weave-root symlinks at names
/// the presented project no longer declares. Minted from
/// `--remove-undeclared-links`.
///
/// Named for what it destroys, per the house rule — links, at undeclared names
/// — rather than for a mode. The destruction is narrow in a way the name has to
/// carry: it unlinks, and the file each link pointed at survives, so the flag
/// must not read as consent to deleting content.
///
/// `Copy`: a zero-sized proof token; see [`DiscardUnlandedConsent`]'s doc comment.
#[derive(Debug, Clone, Copy)]
pub struct RemoveUndeclaredLinksConsent(());

impl RemoveUndeclaredLinksConsent {
    // No `granted()`: nothing in-crate needs to mint one, and this module's
    // rule is that the unconditional mint exists only on tokens some fixture
    // actually needs. The behavior is driven end to end through the flag.

    /// Mint from the parsed `--remove-undeclared-links` value: `Some` iff the
    /// operator passed it. `pub(in crate::cli)`: see
    /// [`DiscardUnlandedConsent::from_flag`]'s doc comment.
    pub(in crate::cli) fn from_flag(remove_undeclared_links: bool) -> Option<Self> {
        remove_undeclared_links.then_some(Self(()))
    }
}

/// Which exit the operator chose out of drift in an rwv-attested generated
/// file. `None` at the call site is the third state — no choice made — and
/// the one that refuses.
///
/// One enum over two independent `Option`s because the exits destroy
/// opposite things: regenerating discards content the operator may have
/// produced deliberately, adopting attests content that may be an accident.
/// Both at once is not a stricter request, it is two contradictory ones,
/// and a type that cannot hold both is what keeps a precedence rule from
/// being invented to break the tie.
#[derive(Debug, Clone, Copy)]
pub enum DriftConsent {
    Regenerate(RegenerateDriftedConsent),
    Adopt(AdoptDriftedConsent),
}
