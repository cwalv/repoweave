//! The three-way merge of a project's pins.
//!
//! One pure function over the merge base's lock, each parent's lock and the
//! merged `rwv.toml`, so every caller that joins two project histories reads
//! pins the same way and none depends on a verb's state.

use std::collections::{BTreeMap, BTreeSet};

use crate::manifest::{Manifest, RepoEntry, RepoPath, Role};
use crate::vcs::CommitId;

/// What one project commit holds: each member's pin and the branch its entry
/// declares. A pre-schema commit holds no declaration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Held {
    pub pins: BTreeMap<RepoPath, CommitId>,
    pub declared: BTreeMap<RepoPath, String>,
    /// The members whose content is their branch, an `owned` or `fork` one's:
    /// taking their pin back takes nothing off it.
    pub by_branch: BTreeSet<RepoPath>,
}

impl Held {
    /// What `manifest` declares, with no pin.
    pub fn declaring(manifest: &Manifest) -> Self {
        let mut held = Self::default();
        for (member, entry) in manifest.iter_entries() {
            held.declare(member, entry);
        }
        held
    }

    pub fn declare(&mut self, member: &RepoPath, entry: &RepoEntry) {
        let branch = entry.branch.local_counterpart().as_str().to_owned();
        self.declared.insert(member.clone(), branch);
        if matches!(entry.role, Role::Owned | Role::Fork) {
            self.by_branch.insert(member.clone());
        }
    }
}

/// Which parent of the merge a pin came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parent {
    First,
    Second,
}

/// A member's history as one checkout of it holds it.
pub trait Reach {
    /// Whether `of` contains `ancestor`.
    fn reaches(&self, member: &RepoPath, ancestor: &CommitId, of: &CommitId) -> Option<bool>;
}

/// What a merge of two project commits has to settle.
pub struct PinMerge<'a> {
    /// The merge base's pins; `None` where the parents share no history.
    pub base: Option<&'a Held>,
    pub first: &'a Held,
    pub second: &'a Held,
    /// The branch each member of the merged `rwv.toml` declares. Its keys are
    /// the merged member set.
    pub merged_declared: &'a BTreeMap<RepoPath, String>,
    /// The commit each member that ran a member merge ended at.
    pub member_merges: &'a BTreeMap<RepoPath, CommitId>,
}

/// A member the merge could not settle by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinFinding {
    /// Each parent decided about the member and taking either side would undo
    /// the other's decision. The first parent's pin is kept, else the only one.
    Unmerged(Asked),
    /// A parent took back the pin of a member that is its branch, and the
    /// merged pin contains the base's again.
    Again(Asked),
    /// The parents declare the member differently: the pin of the side whose
    /// branch the merge keeps is kept, and the other side's is listed.
    DeclaredDiffer {
        member: RepoPath,
        kept: Parent,
        kept_pin: CommitId,
        other_pin: CommitId,
        base_pin: Option<CommitId>,
    },
}

/// Why containment does not settle a member both parents changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// This parent went back to a commit the base's pin contains.
    TakenBack(Parent),
    Removed(Parent),
    /// Neither pin contains the other.
    Apart,
    /// The clone lacks a commit the comparison needs.
    Unseen,
}

/// A member and its three pins, `None` for one a side does not hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub member: RepoPath,
    pub base: Option<CommitId>,
    pub first: Option<CommitId>,
    pub second: Option<CommitId>,
    pub why: Why,
    /// Both parents have it as [`Held::by_branch`].
    pub by_branch: bool,
}

impl Asked {
    fn of(merge: &PinMerge<'_>, member: &RepoPath, why: Why) -> Self {
        let pin = |held: &Held| held.pins.get(member).cloned();
        Self {
            member: member.clone(),
            base: merge.base.and_then(pin),
            first: pin(merge.first),
            second: pin(merge.second),
            why,
            by_branch: [merge.first, merge.second].map(|side| side.by_branch.contains(member))
                == [true, true],
        }
    }

    /// What each side did, the parents called `first` and `second`.
    pub fn told(&self, first: &str, second: &str) -> String {
        let short = |pin: &Option<CommitId>| pin.as_ref().map_or("none", |p| p.short()).to_owned();
        let sides = |by: Parent| match by {
            Parent::First => (first, short(&self.first), second, short(&self.second)),
            Parent::Second => (second, short(&self.second), first, short(&self.first)),
        };
        let was = short(&self.base);
        match self.why {
            Why::TakenBack(by) => {
                let (by, back, other, to) = sides(by);
                format!("{by} took this pin back from {was} to {back}; {other} moved it to {to}")
            }
            Why::Removed(by) => {
                let (by, _, other, to) = sides(by);
                format!("{by} removed it; {other} moved its pin from {was} to {to}")
            }
            Why::Apart | Why::Unseen => format!(
                "{first} pins {} and {second} pins {}, {}",
                short(&self.first),
                short(&self.second),
                match self.why {
                    Why::Unseen => "and this clone lacks a commit it takes to compare them",
                    _ => "neither containing the other",
                }
            ),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergedPins {
    pub pins: BTreeMap<RepoPath, CommitId>,
    pub findings: Vec<PinFinding>,
}

pub fn merge_pins(merge: &PinMerge<'_>, reach: &dyn Reach) -> MergedPins {
    let mut merged = MergedPins::default();
    let members: BTreeSet<&RepoPath> = merge
        .merged_declared
        .keys()
        .chain(merge.base.into_iter().flat_map(|held| held.pins.keys()))
        .collect();
    for member in members {
        let listed = merge.merged_declared.contains_key(member);
        let base = merge.base.and_then(|held| held.pins.get(member));
        let first = merge.first.pins.get(member);
        let second = merge.second.pins.get(member);
        let pin = if let Some(tip) = merge.member_merges.get(member) {
            Some(tip.clone())
        } else if first == second {
            first.cloned()
        } else if first == base {
            second.cloned()
        } else if second == base {
            first.cloned()
        } else {
            match (first, second) {
                (Some(first), Some(second)) if listed => {
                    let (pin, finding) = diverged(merge, reach, member, first, second);
                    merged.findings.extend(finding);
                    Some(pin)
                }
                (first, second) => {
                    let (by, gone, left) = match first {
                        None => (Parent::First, merge.first, merge.second),
                        Some(_) => (Parent::Second, merge.second, merge.first),
                    };
                    if base.is_some()
                        && !gone.declared.contains_key(member)
                        && !left.by_branch.contains(member)
                    {
                        let asked = Asked::of(merge, member, Why::Removed(by));
                        merged.findings.push(PinFinding::Unmerged(asked));
                    }
                    first.or(second).cloned()
                }
            }
        };
        if let Some(pin) = pin.filter(|_| listed) {
            merged.findings.extend(again(merge, reach, member, &pin));
            merged.pins.insert(member.clone(), pin);
        }
    }
    merged
}

fn again(
    merge: &PinMerge<'_>,
    reach: &dyn Reach,
    member: &RepoPath,
    pin: &CommitId,
) -> Option<PinFinding> {
    let was = merge.base?.pins.get(member)?;
    let within = |a, b| a != b && reach.reaches(member, a, b) == Some(true);
    [(Parent::First, merge.first), (Parent::Second, merge.second)]
        .into_iter()
        .filter(|(_, side)| side.by_branch.contains(member))
        .filter_map(|(by, side)| Some((by, side.pins.get(member)?)))
        .find(|(_, to)| within(to, was) && (was == pin || within(was, pin)))
        .map(|(by, _)| PinFinding::Again(Asked::of(merge, member, Why::TakenBack(by))))
}

fn diverged(
    merge: &PinMerge<'_>,
    reach: &dyn Reach,
    member: &RepoPath,
    first: &CommitId,
    second: &CommitId,
) -> (CommitId, Option<PinFinding>) {
    let one_branch = match (
        merge.first.declared.get(member),
        merge.second.declared.get(member),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    };
    let base = merge.base.and_then(|held| held.pins.get(member));
    if one_branch {
        let within = |pin, of| reach.reaches(member, pin, of);
        let by_branch = [merge.first, merge.second].map(|side| side.by_branch.contains(member));
        let back = |pin| match base {
            Some(base) if by_branch != [true, true] => within(pin, base),
            _ => Some(false),
        };
        let why = match (back(first), back(second)) {
            (Some(true), _) => Why::TakenBack(Parent::First),
            (_, Some(true)) => Why::TakenBack(Parent::Second),
            (Some(false), Some(false)) => match (within(first, second), within(second, first)) {
                (Some(true), _) => return (second.clone(), None),
                (_, Some(true)) => return (first.clone(), None),
                (Some(false), Some(false)) => Why::Apart,
                _ => Why::Unseen,
            },
            _ => Why::Unseen,
        };
        let asked = Asked::of(merge, member, why);
        return (first.clone(), Some(PinFinding::Unmerged(asked)));
    }
    let kept_branch = merge.merged_declared.get(member);
    let kept = if kept_branch.is_some()
        && merge.second.declared.get(member) == kept_branch
        && merge.first.declared.get(member) != kept_branch
    {
        Parent::Second
    } else {
        Parent::First
    };
    let (kept_pin, other_pin) = match kept {
        Parent::First => (first, second),
        Parent::Second => (second, first),
    };
    (
        kept_pin.clone(),
        Some(PinFinding::DeclaredDiffer {
            member: member.clone(),
            kept,
            kept_pin: kept_pin.clone(),
            other_pin: other_pin.clone(),
            base_pin: base.cloned(),
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(n: u8) -> CommitId {
        CommitId::parse(&format!("{n:02x}").repeat(20)).unwrap()
    }

    fn member(name: &str) -> RepoPath {
        RepoPath::new(name).unwrap()
    }

    struct Chain(Vec<(u8, u8)>);

    impl Reach for Chain {
        fn reaches(&self, _: &RepoPath, ancestor: &CommitId, of: &CommitId) -> Option<bool> {
            Some(
                ancestor == of
                    || self
                        .0
                        .iter()
                        .any(|(a, o)| commit(*a) == *ancestor && commit(*o) == *of),
            )
        }
    }

    fn held(pin: Option<u8>, branch: Option<&str>) -> Held {
        let mut held = Held::default();
        if let Some(pin) = pin {
            held.pins.insert(member("app"), commit(pin));
        }
        if let Some(branch) = branch {
            held.declared.insert(member("app"), branch.to_owned());
        }
        held
    }

    fn merge(
        base: Option<Held>,
        first: Held,
        second: Held,
        merged_branch: Option<&str>,
        ran: Option<u8>,
        reach: &Chain,
    ) -> MergedPins {
        let mut merged_declared = BTreeMap::new();
        if let Some(branch) = merged_branch {
            merged_declared.insert(member("app"), branch.to_owned());
        }
        let mut member_merges = BTreeMap::new();
        if let Some(tip) = ran {
            member_merges.insert(member("app"), commit(tip));
        }
        merge_pins(
            &PinMerge {
                base: base.as_ref(),
                first: &first,
                second: &second,
                merged_declared: &merged_declared,
                member_merges: &member_merges,
            },
            reach,
        )
    }

    fn pinned(merged: &MergedPins) -> Option<CommitId> {
        merged.pins.get(&member("app")).cloned()
    }

    #[test]
    fn the_side_that_changed_a_pin_wins() {
        let none = Chain(vec![]);
        let base = Some(held(Some(1), Some("main")));
        let kept_first = merge(
            base.clone(),
            held(Some(2), Some("main")),
            held(Some(1), Some("main")),
            Some("main"),
            None,
            &none,
        );
        assert_eq!(pinned(&kept_first), Some(commit(2)));
        let kept_second = merge(
            base,
            held(Some(1), Some("main")),
            held(Some(3), Some("main")),
            Some("main"),
            None,
            &none,
        );
        assert_eq!(pinned(&kept_second), Some(commit(3)));
        assert!(kept_first.findings.is_empty() && kept_second.findings.is_empty());
    }

    #[test]
    fn a_pin_moved_backward_by_one_side_survives_a_side_that_left_it() {
        let none = Chain(vec![]);
        let base = Some(held(Some(5), Some("main")));
        let merged = merge(
            base,
            held(Some(5), Some("main")),
            held(Some(2), Some("main")),
            Some("main"),
            None,
            &none,
        );
        assert_eq!(pinned(&merged), Some(commit(2)));
    }

    #[test]
    fn both_sides_changing_a_pin_alike_keep_that_pin() {
        let none = Chain(vec![]);
        let merged = merge(
            Some(held(Some(1), Some("main"))),
            held(Some(4), Some("main")),
            held(Some(4), Some("main")),
            Some("main"),
            None,
            &none,
        );
        assert_eq!(pinned(&merged), Some(commit(4)));
        assert!(merged.findings.is_empty());
    }

    #[test]
    fn both_sides_changing_a_pin_under_one_branch_keep_the_pin_containing_the_other() {
        let chain = Chain(vec![(2, 3)]);
        let base = Some(held(Some(1), Some("main")));
        let first_holds = merge(
            base.clone(),
            held(Some(3), Some("main")),
            held(Some(2), Some("main")),
            Some("main"),
            None,
            &chain,
        );
        assert_eq!(pinned(&first_holds), Some(commit(3)));
        let second_holds = merge(
            base,
            held(Some(2), Some("main")),
            held(Some(3), Some("main")),
            Some("main"),
            None,
            &chain,
        );
        assert_eq!(pinned(&second_holds), Some(commit(3)));
        assert!(first_holds.findings.is_empty() && second_holds.findings.is_empty());
    }

    #[test]
    fn a_pin_taken_back_or_a_member_removed_is_asked_about_where_the_other_side_moved_it() {
        use Parent::{First, Second};
        let chain = Chain(vec![(1, 2), (1, 3), (2, 3), (4, 5)]);
        for (base, first, second, kept, why) in [
            (2, Some(1), Some(3), Some(1), Some(Why::TakenBack(First))),
            (2, Some(3), Some(1), Some(3), Some(Why::TakenBack(Second))),
            (1, Some(4), Some(5), Some(5), None),
            (1, Some(2), None, Some(2), Some(Why::Removed(Second))),
            (1, None, Some(2), Some(2), Some(Why::Removed(First))),
            (1, None, Some(1), None, None),
        ] {
            let held = |pin: Option<u8>| held(pin, pin.map(|_| "main"));
            let (first, second) = (held(first), held(second));
            let base = Some(held(Some(base)));
            let merged = merge(base, first, second, Some("main"), None, &chain);
            let asked = merged.findings.iter().map(|finding| match finding {
                PinFinding::Unmerged(asked) => asked.why,
                other => panic!("{other:?}"),
            });
            assert_eq!(asked.collect::<Vec<_>>(), Vec::from_iter(why));
            assert_eq!(pinned(&merged), kept.map(commit));
        }
    }

    #[test]
    fn a_member_that_is_its_branch_is_said_where_what_was_taken_back_comes_again() {
        let chain = Chain(vec![(1, 2), (1, 3), (2, 3), (2, 9)]);
        let owned = |pin: Option<u8>| {
            let mut held = held(pin, pin.map(|_| "main"));
            held.by_branch.extend(pin.map(|_| member("app")));
            held
        };
        for (first, second, ran, kept, again) in [
            (Some(3), Some(1), None, 3, true),
            (Some(2), Some(1), Some(9), 9, true),
            (Some(2), Some(1), None, 1, false),
            (Some(3), None, None, 3, false),
        ] {
            let (first, second) = (owned(first), owned(second));
            let base = Some(owned(Some(2)));
            let merged = merge(base, first, second, Some("main"), ran, &chain);
            assert_eq!(pinned(&merged), Some(commit(kept)));
            assert_eq!(matches!(merged.findings[..], [PinFinding::Again(_)]), again);
            assert_eq!(merged.findings.is_empty(), !again);
        }
    }

    #[test]
    fn diverged_pins_under_one_branch_keep_the_first_and_report_unmerged() {
        let none = Chain(vec![]);
        let merged = merge(
            Some(held(Some(1), Some("main"))),
            held(Some(2), Some("main")),
            held(Some(3), Some("main")),
            Some("main"),
            None,
            &none,
        );
        assert_eq!(pinned(&merged), Some(commit(2)));
        assert_eq!(
            merged.findings,
            vec![PinFinding::Unmerged(Asked {
                member: member("app"),
                base: Some(commit(1)),
                first: Some(commit(2)),
                second: Some(commit(3)),
                why: Why::Apart,
                by_branch: false,
            })]
        );
    }

    #[test]
    fn parents_declaring_a_member_differently_keep_the_pin_of_the_side_whose_branch_the_merge_keeps(
    ) {
        let none = Chain(vec![]);
        let base = Some(held(Some(1), Some("main")));
        let merged = merge(
            base,
            held(Some(2), Some("main")),
            held(Some(3), Some("dev")),
            Some("dev"),
            None,
            &none,
        );
        assert_eq!(pinned(&merged), Some(commit(3)));
        assert_eq!(
            merged.findings,
            vec![PinFinding::DeclaredDiffer {
                member: member("app"),
                kept: Parent::Second,
                kept_pin: commit(3),
                other_pin: commit(2),
                base_pin: Some(commit(1)),
            }]
        );
    }

    #[test]
    fn a_side_that_declares_nothing_takes_the_differing_declaration_arm() {
        let none = Chain(vec![]);
        let merged = merge(
            Some(held(Some(1), None)),
            held(Some(2), None),
            held(Some(3), Some("main")),
            Some("main"),
            None,
            &none,
        );
        assert_eq!(pinned(&merged), Some(commit(3)));
        assert!(matches!(
            merged.findings[..],
            [PinFinding::DeclaredDiffer { .. }]
        ));
    }

    #[test]
    fn a_member_only_one_side_added_keeps_that_sides_pin() {
        let none = Chain(vec![]);
        let base = Some(held(None, None));
        let by_second = merge(
            base.clone(),
            held(None, None),
            held(Some(7), Some("main")),
            Some("main"),
            None,
            &none,
        );
        assert_eq!(pinned(&by_second), Some(commit(7)));
        let by_first = merge(
            base,
            held(Some(6), Some("main")),
            held(None, None),
            Some("main"),
            None,
            &none,
        );
        assert_eq!(pinned(&by_first), Some(commit(6)));
    }

    #[test]
    fn a_member_the_merged_manifest_drops_leaves_the_lock() {
        let none = Chain(vec![]);
        let merged = merge(
            Some(held(Some(1), Some("main"))),
            held(Some(2), Some("main")),
            held(Some(1), Some("main")),
            None,
            None,
            &none,
        );
        assert_eq!(merged.pins.keys().collect::<BTreeSet<_>>(), BTreeSet::new());
    }

    #[test]
    fn a_member_that_ran_a_member_merge_is_pinned_at_where_the_merge_ended() {
        let none = Chain(vec![]);
        let merged = merge(
            Some(held(Some(1), Some("main"))),
            held(Some(2), Some("main")),
            held(Some(3), Some("main")),
            Some("main"),
            Some(9),
            &none,
        );
        assert_eq!(pinned(&merged), Some(commit(9)));
        assert!(merged.findings.is_empty());
    }
}
