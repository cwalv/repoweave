//! The HEAD of a checkout that goes to another branch or onto none. A commit of a
//! person's in the middle of it would have the texts of the one on the other. The
//! index is locked until the entry closes, so git makes none. Git tells whoever
//! finds that lock after a kill to remove it, and so the index changes last of all
//! before HEAD: until then they commit what they had to the branch they were on. A
//! branch that comes with it is made before, and what it leaves goes or moves after.

use super::checkouts::OfIndex;
use super::effects::Makes;
use super::{Asks, Became, Piece, Run, Stands, Together, Way};
use crate::parallel::side_by_side;
use crate::plan::Between;
use crate::vcs::{Logged, OnCommit, RawRefName, RefMove, Untouched};
use crate::whose::change::{BranchAt, CheckoutAt, RefAt, StoreAt};
use std::collections::{BTreeMap, BTreeSet};

/// What of a checkout's HEAD and index is still to be brought to a side.
pub(super) struct Turn {
    pub(super) at: CheckoutAt,
    pub(super) head: Option<(usize, Between<RefAt, OnCommit>)>,
    pub(super) index: Option<(usize, OfIndex)>,
    /// Who else was on a branch as it left that, by the branch.
    pub(super) others: BTreeMap<CheckoutAt, RawRefName>,
}

impl Turn {
    fn store(&self) -> &StoreAt {
        let of_head = self.head.as_ref().map(|(_, it)| it.at.store());
        let of_index = self.index.as_ref().map(|(_, it)| it.store());
        of_head.or(of_index).expect("it has one of the two")
    }
}

pub(super) fn turn_of(turns: &mut Vec<Turn>, at: CheckoutAt) -> &mut Turn {
    let n = turns.iter().position(|turn| turn.at == at);
    let n = n.unwrap_or_else(|| {
        turns.push(Turn {
            at,
            head: None,
            index: None,
            others: BTreeMap::new(),
        });
        turns.len() - 1
    });
    &mut turns[n]
}

pub(super) fn said(on: &OnCommit) -> String {
    match &on.branch {
        Some(branch) => format!("branch {branch}"),
        None => format!("{} on no branch", on.commit.short()),
    }
}

/// As git spells it in the log, by which it finds the branch before this one.
fn logged_as(on: &OnCommit) -> &str {
    let branch = on.branch.as_ref().map(|branch| branch.as_str());
    branch.unwrap_or(on.commit.as_str())
}

fn branch_of(head: &RefAt, on: &OnCommit) -> Option<RefAt> {
    let branch = on.branch.clone()?;
    let store = head.store().clone();
    Some(RefAt::Branch(BranchAt { store, branch }))
}

/// The checkouts whose HEAD stands where it did before.
pub(super) fn to_turn(pieces: &[Piece], standing: &[Stands]) -> BTreeSet<CheckoutAt> {
    let to_turn = pieces.iter().zip(standing).filter_map(|it| match it {
        (Piece::Head(_, at, _), Stands::From) => Some(at.clone()),
        _ => None,
    });
    to_turn.collect()
}

/// `refs` by whether they move before `turns` go the same `way` or after them. Git writes
/// the log of the HEAD that is on a branch along with that, and holds a clone's own
/// meanwhile, so what a HEAD comes to is there before it turns, and what it leaves moves
/// once it has.
pub(super) fn around_the_turns(
    refs: Vec<Together>,
    turns: &[Turn],
    way: Way,
) -> [Vec<Together>; 2] {
    let left = turns.iter().filter_map(|turn| {
        let (_, it) = turn.head.as_ref()?;
        let leaves = match way {
            Way::On => &it.from,
            Way::Back | Way::Neither => &it.to,
        };
        branch_of(&it.at, leaves)
    });
    let left: BTreeSet<RefAt> = left.collect();
    let mut around = [Vec::new(), Vec::new()];
    for Together { store, moves } in refs {
        let is_left = |(_, (one, _)): &(usize, (RefMove, _))| left.contains(&one.at);
        let (after, before): (Vec<_>, Vec<_>) = moves.into_iter().partition(is_left);
        for (all, moves) in around.iter_mut().zip([before, after]) {
            if !moves.is_empty() {
                let store = store.clone();
                all.push(Together { store, moves });
            }
        }
    }
    around
}

impl Run<'_, '_> {
    /// Where the branch it's on stands is that branch's to say.
    pub(super) fn head_stands(
        &self,
        it: &Between<RefAt, OnCommit>,
        at: &CheckoutAt,
        logged: Logged,
    ) -> Result<Stands, String> {
        let now = head_now(self.writer.untouched, at)?;
        let is_on = |on: &OnCommit| match &on.branch {
            None => now.as_ref() == Some(on),
            branch => now.as_ref().is_some_and(|now| now.branch == *branch),
        };
        Ok(match () {
            () if logged == Logged::ThenOthers => Stands::Beyond,
            () if is_on(&it.to) => Stands::To {
                ours: logged == Logged::Last,
            },
            () if is_on(&it.from) => match now {
                Some(now) if now.commit != it.from.commit => Stands::Theirs(format!(
                    "somebody has brought it to {} since",
                    now.commit.short()
                )),
                _ => Stands::From,
            },
            () => Stands::Theirs(match now {
                Some(now) => format!("somebody has it on {} now", said(&now)),
                None => "somebody has it on a branch that isn't there".to_owned(),
            }),
        })
    }

    /// Have each of `turns` go the same `way`, those of one store one after the other and
    /// the stores side by side.
    pub(super) fn turn_all(
        &self,
        turns: &[Turn],
        way: Way,
        [id, why]: [&str; 2],
        told: &mut [Became],
    ) -> Result<(), String> {
        if turns.is_empty() {
            return Ok(());
        }
        if way == Way::On {
            let indexes = turns.iter().filter_map(|turn| turn.index.as_ref());
            let indexes: Vec<OfIndex> = indexes.map(|(_, it)| it.clone()).collect();
            self.ready_indexes(&indexes, id, |it, why| format!("{}: {why}", it.checkout()))?;
        }
        let asks = self.writer.asks();
        let turning = Turning { asks, way, id, why };
        let turned: Result<Vec<_>, String> = if self.effects.sees_each() {
            let one_by_one = turns.iter();
            one_by_one
                .map(|turn| turning.turns(&self.effects, turn))
                .collect()
        } else {
            let jobs = crate::parallel::resolve_jobs(None);
            let turned =
                self.effects
                    .make("have the checkouts on their branches or commits", |by| {
                        let turns_one = |turn: &Turn| turning.turns(by, turn);
                        side_by_side(turns, jobs, Turn::store, || true, turns_one)
                    });
            turned.into_iter().flatten().collect()
        };
        for (n, became) in turned?.into_iter().flatten() {
            told[n] = became;
        }
        Ok(())
    }
}

/// What turns a checkout, by itself or beside others.
struct Turning<'t> {
    asks: Asks<'t>,
    way: Way,
    id: &'t str,
    why: &'t str,
}

impl Turning<'_> {
    /// What became of its HEAD and its index, by their numbers.
    fn turns(&self, by: &impl Makes, turn: &Turn) -> Result<Vec<(usize, Became)>, String> {
        let turned = self.turn(by, turn);
        turned.map_err(|why| format!("{}: {why}", turn.at))
    }

    fn turn(&self, by: &impl Makes, turn: &Turn) -> Result<Vec<(usize, Became)>, String> {
        let ends = turn.head.as_ref().map(|(_, it)| match self.way {
            Way::On => (&it.at, [&it.from, &it.to]),
            Way::Back | Way::Neither => (&it.at, [&it.to, &it.from]),
        });
        let mut became = Vec::new();
        if let Some((head, ends)) = ends {
            self.may_turn(turn, head, ends, self.way)?;
        }
        if let (Way::On, Some((n, index))) = (self.way, &turn.index) {
            index.put(by, self.id)?;
            became.push((*n, Became::Written));
        }
        if let (Some((head, ends)), Some((n, _))) = (ends, &turn.head) {
            self.may_turn(turn, head, ends, self.way)?;
            self.turn_head(by, &turn.at, ends)?;
            became.push((*n, Became::Written));
        }
        if let (Way::Back, Some((n, index))) = (self.way, &turn.index) {
            let back = index.put_back(by, self.id);
            let back = back.map_or_else(Became::Left, |()| Became::Written);
            became.push((*n, back));
        }
        Ok(became)
    }

    /// Git asks nobody whether another checkout has the branch where a HEAD is
    /// written by itself.
    fn may_turn(
        &self,
        Turn { at, others, .. }: &Turn,
        head: &RefAt,
        [from, to]: [&OnCommit; 2],
        way: Way,
    ) -> Result<(), String> {
        let untouched = self.asks.untouched;
        let is_on_it = match &from.branch {
            None => head_now(untouched, at)?.as_ref() == Some(from),
            branch => {
                let on = untouched.branch_on(&at.0);
                let on = on.map_err(|e| format!("{e:#}"))?;
                on == *branch
            }
        };
        if !is_on_it {
            let now = head_now(untouched, at)?;
            let now = now.map_or_else(|| "nothing".to_owned(), |now| said(&now));
            return Err(format!("somebody has it on {now} now"));
        }
        let Some(branch) = branch_of(head, to) else {
            return Ok(());
        };
        let were_there = others
            .iter()
            .filter(|(_, on)| Some(*on) == to.branch.as_ref());
        let may_be = were_there.map(|(by, _)| by).chain([at]);
        let may_be = may_be.map(crate::plan::snapshot::checkout_named).collect();
        self.asks
            .in_their_checkouts(&[(branch.clone(), None)], &may_be)?;
        let tip = self.asks.refs.stands(&branch);
        match tip.map_err(|e| format!("{e:#}"))? {
            Some(tip) if way == Way::On && tip != to.commit => {
                Err(format!("{branch} was moved to {} in between", tip.short()))
            }
            None => Err(format!("{branch} was removed in between")),
            Some(_) => Ok(()),
        }
    }

    fn turn_head(
        &self,
        by: &impl Makes,
        at: &CheckoutAt,
        [from, to]: [&OnCommit; 2],
    ) -> Result<(), String> {
        let (from, onto) = (logged_as(from), logged_as(to));
        let why = format!("checkout: moving from {from} to {onto}, {}", self.why);
        by.make("have a checkout on its branch or commit", |by| {
            self.asks.files.put_on(by, &at.0, to, &why)
        })
        .map_err(|e| format!("{e:#}"))
    }
}

pub(super) fn head_now(
    untouched: &dyn Untouched,
    at: &CheckoutAt,
) -> Result<Option<OnCommit>, String> {
    let head = untouched.head_in(&at.0);
    let (branch, commit) = head.map_err(|e| format!("{e:#}"))?;
    Ok(commit.map(|commit| OnCommit { branch, commit }))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::plan::back::WhyNotBack;
    use crate::plan::linked::{NewCheckout, On};
    use crate::plan::snapshot::Snapshot;
    use crate::plan::{Change, Draft, HeadAt, NoneBack, Otherwise, Plan, Planned, WhyNot};
    use crate::vcs::{CommitId, OnDisk, RawRefName, Stands as At, Tracked, WriteBit};
    use crate::whose::change::StoreAt;
    use crate::writer::effects::SeesEach;
    use crate::writer::on_disk::sample::{git, made, Weave};
    use crate::writer::{Ended, NotWritten};
    use std::cell::Cell;
    use std::path::{Path, PathBuf};
    use WriteBit::{ReadOnly, Writable};

    const OWN: &str = "own";
    const OTHER: &str = "other";
    const TURNS: &str = "have a checkout on its branch or commit";

    struct Before<F: Fn(usize, &str)>(F);

    impl<F: Fn(usize, &str)> SeesEach for Before<F> {
        fn before(&self, n: usize, what: &str, _: &[u32]) {
            (self.0)(n, what);
        }

        fn after(&self, _: usize) {}
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(in crate::writer) enum Way {
        OntoNone,
        OntoNew,
        OntoStanding,
        OntoForward,
        ToAnother,
        ToANewOne,
        /// What it leaves goes back to the commit before.
        ToAnotherAsOwnMoves,
        ToANewOneAsOwnMoves,
    }

    impl Way {
        pub(in crate::writer) const ALL: [Self; 8] = [
            Self::OntoNone,
            Self::OntoNew,
            Self::OntoStanding,
            Self::OntoForward,
            Self::ToAnother,
            Self::ToANewOne,
            Self::ToAnotherAsOwnMoves,
            Self::ToANewOneAsOwnMoves,
        ];

        fn begins_on_none(self) -> bool {
            matches!(self, Self::OntoNew | Self::OntoStanding | Self::OntoForward)
        }

        fn moves_own(self) -> bool {
            matches!(self, Self::ToAnotherAsOwnMoves | Self::ToANewOneAsOwnMoves)
        }

        /// What it's on then: a branch, or none.
        fn comes_to(self) -> Option<&'static str> {
            match self {
                Self::OntoNone => None,
                Self::OntoNew | Self::OntoForward | Self::ToANewOne | Self::ToANewOneAsOwnMoves => {
                    Some("new")
                }
                Self::OntoStanding | Self::ToAnother | Self::ToAnotherAsOwnMoves => Some(OTHER),
            }
        }
    }

    /// A clone's own checkout, or one linked to a clone, on [`OWN`], whose files
    /// [`OTHER`] changes, takes away and adds to.
    #[derive(Debug, Clone)]
    pub(in crate::writer) struct Stage {
        at: CheckoutAt,
        store: StoreAt,
    }

    impl Stage {
        pub(in crate::writer) fn of(weave: &Weave, is_linked: bool) -> Self {
            match is_linked {
                true => Self {
                    at: weave.member(),
                    store: weave.store("a"),
                },
                false => Self {
                    at: CheckoutAt(weave.dir.join("b")),
                    store: weave.store("b"),
                },
            }
        }

        pub(in crate::writer) fn set(&self, way: Way) {
            let at = &self.at.0;
            git(at, &["switch", "-q", "--orphan", OWN]);
            std::fs::write(at.join("changes"), "own").unwrap();
            std::fs::write(at.join("goes"), "goes").unwrap();
            std::fs::write(at.join("stays"), "stayed").unwrap();
            git(at, &["add", "."]);
            git(at, &["commit", "-q", "-m", "before"]);
            std::fs::write(at.join("stays"), "stays").unwrap();
            git(at, &["add", "."]);
            git(at, &["commit", "-q", "-m", OWN]);
            git(at, &["switch", "-q", "-c", OTHER]);
            std::fs::write(at.join("changes"), "other").unwrap();
            std::fs::create_dir(at.join("in")).unwrap();
            std::fs::write(at.join("in/comes"), "comes").unwrap();
            git(at, &["rm", "-q", "goes"]);
            git(at, &["add", "."]);
            git(at, &["commit", "-q", "-m", OTHER]);
            git(at, &["switch", "-q", OWN]);
            git(at, &["pack-refs", "--all"]);
            if way == Way::OntoForward {
                git(at, &["branch", "-q", "new"]);
            }
            if way.begins_on_none() {
                git(at, &["switch", "-q", "--detach"]);
            }
        }

        fn branch(&self, name: &str) -> BranchAt {
            BranchAt {
                store: self.store.clone(),
                branch: RawRefName::new(name),
            }
        }

        fn commit(&self, name: &str) -> CommitId {
            CommitId::parse(&git(&self.at.0, &["rev-parse", name])).unwrap()
        }

        fn leaves(&self, way: Way) -> HeadAt {
            match way.begins_on_none() {
                true => HeadAt::Lone(self.store.clone()),
                false => self.branch(OWN).into(),
            }
        }

        fn on(&self, way: Way) -> On {
            let to = self.commit(OTHER);
            match way {
                Way::OntoNone => On::None(self.store.clone(), to),
                Way::OntoNew | Way::ToANewOne | Way::ToANewOneAsOwnMoves => {
                    On::New(self.branch("new"), to)
                }
                Way::OntoForward => On::Forward(self.branch("new"), to),
                Way::OntoStanding | Way::ToAnother | Way::ToAnotherAsOwnMoves => {
                    On::Standing(self.branch(OTHER))
                }
            }
        }

        pub(in crate::writer) fn switches(&self, way: Way, draft: &mut Draft<CommitId>) {
            draft.switches(self.at.clone(), self.leaves(way), self.on(way), Writable);
            if way.moves_own() {
                draft.moves(self.own(), Some(self.commit("own~")));
            }
        }

        fn own(&self) -> RefAt {
            RefAt::Branch(self.branch(OWN))
        }

        /// Commands that write in it and leave it as it was, which sweeps what a
        /// killed run laid there.
        #[cfg(unix)]
        pub(in crate::writer) fn goes_and_comes(&self, weave: &Weave) -> Result<(), NotWritten> {
            let stands = self.commit("HEAD");
            let ends = [OWN, OTHER].map(|name| self.commit(name));
            let other = ends.into_iter().find(|end| *end != stands).unwrap();
            for to in [other, stands] {
                let head = match self.name().as_str() {
                    "HEAD" => HeadAt::Lone(self.store.clone()),
                    branch => self.branch(branch).into(),
                };
                let plan = weave.plan(|draft| {
                    draft.brings(self.at.clone(), head.clone(), to.clone(), Writable, &[]);
                });
                weave.writer().write(&plan, &weave.typed("other")).this?;
            }
            Ok(())
        }

        /// The clone that the linked checkout is of comes to be on the same branch.
        pub(in crate::writer) fn shares_own(&self, weave: &Weave) {
            let clone = weave.dir.join("a");
            git(&clone, &["switch", "-q", "--ignore-other-worktrees", OWN]);
        }

        fn branches(&self) -> String {
            let format = "--format=%(refname:short) %(objectname)";
            git(&self.at.0, &["for-each-ref", format, "refs/heads"])
        }

        /// All that a person sees of it.
        fn state(&self) -> Vec<String> {
            let at = &self.at.0;
            let files = crate::writer::on_disk::sample::below(at).into_iter();
            let is_gits = |file: &PathBuf| {
                let mut names = file.strip_prefix(at).unwrap().components();
                names.next().is_some_and(|name| name.as_os_str() == ".git")
            };
            let files = files.filter(|file| !is_gits(file));
            let mut state: Vec<String> = files
                .map(|file| format!("{file:?} {:?}", std::fs::read(&file).unwrap()))
                .collect();
            state.sort();
            for args in [
                &["rev-parse", "--abbrev-ref", "HEAD"][..],
                &["rev-parse", "HEAD"],
                &["ls-files", "-s"],
                &["status", "--porcelain", "--ignored"],
            ] {
                state.push(git(at, args));
            }
            state.push(self.branches());
            state
        }

        pub(in crate::writer) fn name(&self) -> String {
            git(&self.at.0, &["rev-parse", "--abbrev-ref", "HEAD"])
        }
    }

    /// Each checkout, and in tables those whose HEAD moves beside a branch.
    fn staged(way: Way, test: impl Fn(&Weave, &Stage, &str)) {
        for storage in crate::git::ref_storages() {
            let beside_a_branch = way.comes_to() == Some("new") || way.moves_own();
            if !storage.is_empty() && !beside_a_branch {
                continue;
            }
            for is_linked in [false, true] {
                let dir = crate::tempdir().unwrap();
                let weave = Weave::make(&dir.path().join("weave"), storage);
                let stage = Stage::of(&weave, is_linked);
                stage.set(way);
                test(
                    &weave,
                    &stage,
                    &format!("{way:?}, {storage:?}, {is_linked}"),
                );
            }
        }
    }

    fn write(weave: &Weave, plan: &Plan) -> Ended {
        let went = weave.writer().write(plan, &weave.typed("write")).this;
        went.unwrap().unwrap()
    }

    fn undo(weave: &Weave) {
        let writer = weave.writer();
        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(undo.left(), [], "{undo}");
        let went = writer.write(&undo, &weave.typed("undo")).this;
        went.unwrap().unwrap();
    }

    #[test]
    fn a_checkout_goes_each_way_with_a_persons_files_and_back() {
        for way in Way::ALL {
            staged(way, |weave, stage, of| {
                let at = &stage.at.0;
                std::fs::write(at.join("stays"), "edited").unwrap();
                std::fs::write(at.join("staged"), "staged").unwrap();
                git(at, &["add", "staged"]);
                std::fs::write(at.join("theirs"), "untracked").unwrap();
                let others = || {
                    let branches = stage.branches();
                    let moves = |line: &&str| {
                        line.starts_with("new ") || way.moves_own() && line.starts_with("own ")
                    };
                    let others = branches.lines().filter(|line| !moves(line));
                    others.map(str::to_owned).collect::<Vec<_>>()
                };
                let (before, branches) = (stage.state(), others());
                let was = stage.commit("HEAD");
                let own = stage.commit(if way.moves_own() { "own~" } else { OWN });
                let plan = weave.plan(|draft| stage.switches(way, draft));
                let ended = write(weave, &plan);
                assert_eq!(stage.commit(OWN), own, "{of}");

                assert_eq!(stage.name(), way.comes_to().unwrap_or("HEAD"), "{of}");
                let to = stage.commit(OTHER);
                assert_eq!(stage.commit("HEAD"), to, "{of}");
                assert_eq!(others(), branches, "{of}");
                let status = git(at, &["status", "--porcelain"]);
                assert_eq!(status, "A  staged\n M stays\n?? theirs", "{of}");
                let read = |path: &str| std::fs::read_to_string(at.join(path)).unwrap();
                let texts = ["changes", "in/comes", "stays", "theirs"].map(read);
                let expected = ["other", "comes", "edited", "untracked"];
                assert_eq!(texts, expected, "{of}");
                assert!(!at.join("goes").exists(), "{of}");
                assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{of}");

                let from = match way.begins_on_none() {
                    true => was.as_str(),
                    false => OWN,
                };
                let onto = way.comes_to().unwrap_or(to.as_str());
                let log = git(at, &["log", "-g", "-1", "--format=%gs", "HEAD"]);
                let says = format!(
                    "checkout: moving from {from} to {onto}, rwv write, {}",
                    ended.id
                );
                assert_eq!(log, says, "{of}");
                let before_it = git(at, &["rev-parse", "--abbrev-ref", "@{-1}"]);
                let named = if way.begins_on_none() { "" } else { OWN };
                assert_eq!(before_it, named, "{of}");

                let there = stage.state();
                let logged = || git(at, &["log", "-g", "--format=%gs", "HEAD"]);
                let log = logged();
                undo(weave);
                assert_eq!(stage.state(), before, "{of}");
                let now = logged();
                let says = now.strip_suffix(&log).unwrap().trim_end();
                assert_eq!(says.lines().count(), 1, "{of}: {says}");
                assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{of}");
                write(weave, &weave.plan(|draft| stage.switches(way, draft)));
                assert_eq!(stage.state(), there, "{of}");
            });
        }
    }

    #[test]
    fn git_goes_back_by_itself_to_what_a_checkout_was_on_before() {
        for storage in crate::git::ref_storages() {
            let dir = crate::tempdir().unwrap();
            let template = Weave::make(&dir.path().join("template"), storage);
            for way in Way::ALL {
                let of = format!("{way:?}, {storage:?}");
                let weave = template.copied(&dir.path().join(format!("{way:?}")));
                let stage = Stage::of(&weave, false);
                stage.set(way);
                let comes_back_to = if way.moves_own() { "own~" } else { "HEAD" };
                let was = (stage.name(), stage.commit(comes_back_to));
                write(&weave, &weave.plan(|draft| stage.switches(way, draft)));
                assert_eq!(stage.name(), way.comes_to().unwrap_or("HEAD"), "{of}");
                let before = git(&stage.at.0, &["rev-parse", "@{-1}"]);
                assert_eq!(before, was.1.as_str(), "{of}");
                match way.begins_on_none() {
                    true => git(&stage.at.0, &["switch", "-q", "--detach", "-"]),
                    false => git(&stage.at.0, &["switch", "-q", "-"]),
                };
                assert_eq!((stage.name(), stage.commit("HEAD")), was, "{of}");
            }
        }
    }

    #[test]
    fn a_role_goes_both_ways_with_its_pin_and_another_checkout_in_one_plan() {
        for (way, bit) in [(Way::OntoNone, ReadOnly), (Way::OntoNew, Writable)] {
            let (_dir, weave) = made();
            let stage = Stage::of(&weave, false);
            stage.set(way);
            if bit == Writable {
                let plan = weave.plan(|draft| {
                    draft.has_files(stage.at.clone(), stage.store.clone(), ReadOnly);
                });
                write(&weave, &plan);
            }
            let is_read_only = |path: &str| {
                let file = stage.at.0.join(path).metadata().unwrap();
                file.permissions().readonly()
            };
            let member = || git(&weave.member().0, &["rev-parse", "HEAD"]);
            let (before, project) = (stage.state(), member());
            let plan = weave.plan(|draft| {
                let (at, leaves) = (stage.at.clone(), stage.leaves(way));
                draft.switches(at.clone(), leaves, stage.on(way), bit);
                draft.has_files(at, stage.store.clone(), bit);
                let head = weave.head_of(&weave.member(), "a");
                draft.brings(
                    weave.member(),
                    head,
                    weave.commit("a", "after"),
                    Writable,
                    &[],
                );
            });
            write(&weave, &plan);
            let bits = ["changes", "stays", "in/comes"].map(is_read_only);
            assert_eq!(bits, [bit == ReadOnly; 3], "{way:?}");
            assert_eq!(member(), weave.commit("a", "after").as_str());
            undo(&weave);
            assert_eq!((stage.state(), member()), (before, project), "{way:?}");
            let bits = ["changes", "stays", "goes"].map(is_read_only);
            assert_eq!(bits, [bit == Writable; 3], "{way:?}");
        }
    }

    fn planned(weave: &Weave, stage: &Stage, leaves: &HeadAt, on: &On) -> Planned<Plan> {
        let planned = crate::plan::planned(&weave.writer().snapshot(), &|_, mut draft| {
            draft.switches(stage.at.clone(), leaves.clone(), on.clone(), Writable);
            Ok(Planned::Plan(draft))
        });
        planned.unwrap()
    }

    type Does<'t> = &'t dyn Fn(&Path);
    type Calls<'t> = &'t dyn Fn(&mut Draft<CommitId>);

    #[test]
    fn what_a_person_has_in_the_way_or_is_in_the_middle_of_keeps_it_where_it_is() {
        let puts = |at: &Path, path: &str, text: &str| std::fs::write(at.join(path), text).unwrap();
        let fails = |at: &Path, args: &[&str]| {
            let mut git = crate::git::git_command_in_test();
            git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
            let out = git.args(args).current_dir(at).output().unwrap();
            assert!(!out.status.success(), "{args:?}");
        };
        let diverges = |at: &Path| {
            puts(at, "changes", "mine");
            git(at, &["commit", "-q", "-a", "-m", "mine"]);
        };
        let cases: [(&str, Does<'_>); 10] = [
            ("changes: it was changed", &|at| puts(at, "changes", "mine")),
            ("changes: it has something staged", &|at| {
                puts(at, "changes", "mine");
                git(at, &["add", "changes"]);
            }),
            ("goes: it was changed", &|at| puts(at, "goes", "mine")),
            ("in/comes: a file that git doesn't track", &|at| {
                std::fs::create_dir(at.join("in")).unwrap();
                puts(at, "in/comes", "mine");
            }),
            ("in/comes: a file that git doesn't track", &|at| {
                let exclude = git(at, &["rev-parse", "--git-path", "info/exclude"]);
                std::fs::create_dir_all(at.join(&exclude).parent().unwrap()).unwrap();
                puts(at, &exclude, "comes");
                std::fs::create_dir(at.join("in")).unwrap();
                puts(at, "in/comes", "mine");
            }),
            ("a merge is stopped in it", &|at| {
                diverges(at);
                fails(at, &["merge", OTHER]);
            }),
            ("a rebase is stopped in it", &|at| {
                diverges(at);
                fails(at, &["rebase", OTHER]);
            }),
            ("a cherry-pick is stopped in it", &|at| {
                diverges(at);
                fails(at, &["cherry-pick", OTHER]);
            }),
            ("a bisect is stopped in it", &|at| {
                git(at, &["bisect", "start"]);
            }),
            ("stays is in conflict in it", &|at| {
                puts(at, "stays", "stashed");
                git(at, &["stash", "-q"]);
                puts(at, "stays", "mine");
                git(at, &["commit", "-q", "-a", "-m", "mine"]);
                fails(at, &["stash", "pop"]);
            }),
        ];
        for (why, does) in cases {
            for way in [Way::OntoNone, Way::ToAnother] {
                // A rebase has it on none already.
                if why.contains("rebase") && way == Way::OntoNone {
                    continue;
                }
                let (_dir, weave) = made();
                let stage = Stage::of(&weave, true);
                stage.set(Way::ToAnother);
                does(&stage.at.0);
                let before = stage.state();
                let leaves = match why.contains("rebase") {
                    true => HeadAt::Lone(stage.store.clone()),
                    false => stage.leaves(way),
                };
                let on = stage.on(way);
                let now = weave.writer().snapshot();
                let said = why_not_switched(&now, &stage, &leaves, &on);
                let said = said.map(|said| said.to_string()).unwrap_or_default();
                assert!(said.starts_with(why), "{way:?}: {said}");
                let Planned::Refused(refused) = planned(&weave, &stage, &leaves, &on) else {
                    panic!("{why}: it was planned");
                };
                assert_eq!(refused, format!("{}: {said}", stage.at));
                assert_eq!(stage.state(), before, "{why}");
            }
        }
    }

    fn why_not_switched(
        now: &Snapshot<'_>,
        stage: &Stage,
        leaves: &HeadAt,
        on: &On,
    ) -> Option<WhyNot> {
        now.why_not(&stage.at, &|draft: &mut Draft<CommitId>| {
            draft.switches(stage.at.clone(), leaves.clone(), on.clone(), Writable);
        })
    }

    fn planned_otherwise(
        weave: &Weave,
        stage: &Stage,
        to: &str,
        otherwise: &Otherwise,
    ) -> Result<Plan, String> {
        let planned = crate::plan::planned(&weave.writer().snapshot(), &|_, mut draft| {
            draft.switches_otherwise(
                stage.at.clone(),
                stage.branch(OWN),
                On::New(stage.branch("new"), stage.commit(to)),
                Writable,
                otherwise.clone(),
            );
            Ok(Planned::Plan(draft))
        });
        match planned.unwrap() {
            Planned::Plan(plan) => Ok(plan),
            Planned::Refused(why) => Err(why),
            other => panic!("{other:?}"),
        }
    }

    /// That a person's edit in "stays" is and stays there.
    fn as_edited(stage: &Stage) -> Otherwise {
        let at = &stage.at.0;
        std::fs::write(at.join("stays"), "edited").unwrap();
        let text = |id| Tracked {
            mode: "100644".to_owned(),
            id,
        };
        let stands = At {
            index: Some(text(git(at, &["rev-parse", ":stays"]))),
            file: Some(OnDisk::Recorded(text(git(
                at,
                &["hash-object", "-w", "stays"],
            )))),
        };
        let named = || [("stays".into(), stands.clone())].into();
        Otherwise {
            taken_up: named(),
            comes_to: named(),
            ..Otherwise::default()
        }
    }

    /// Each with what it has to get before it goes to a branch where files are written.
    const IN_PART: [(usize, Does<'static>); 3] = [
        (0, &|at| {
            git(at, &["sparse-checkout", "set", "--no-cone", "/stays"]);
            assert!(!at.join("changes").exists());
        }),
        (0, &|at| {
            git(at, &["sparse-checkout", "set", "--cone", "--sparse-index"]);
        }),
        (1, &|at| {
            let gone = git(at, &["rev-parse", "other:changes"]);
            let store = git(
                at,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            );
            let gone = Path::new(&store)
                .join("objects")
                .join(&gone[..2])
                .join(&gone[2..]);
            std::fs::remove_file(gone).unwrap();
            git(at, &["config", "remote.o.url", "/nowhere"]);
            git(at, &["config", "remote.o.promisor", "true"]);
        }),
    ];

    #[test]
    fn a_checkout_in_part_goes_to_a_branch_with_each_text_it_has_to_get_named() {
        for (n, (lacks, does)) in IN_PART.into_iter().enumerate() {
            for is_linked in [false, true] {
                let of = format!("{n}, {is_linked}");
                let (_dir, weave) = made();
                let stage = Stage::of(&weave, is_linked);
                stage.set(Way::ToANewOne);
                does(&stage.at.0);
                let otherwise = as_edited(&stage);
                let marks = || git(&stage.at.0, &["ls-files", "-v"]);
                let (before, marked) = (stage.state(), marks());
                for otherwise in [&Otherwise::default(), &otherwise] {
                    let planned = planned_otherwise(&weave, &stage, OTHER, otherwise);
                    let plan = planned.unwrap();
                    let to_get = plan.to_get().values().map(|texts| texts.len());
                    assert_eq!(to_get.sum::<usize>(), lacks, "{of}");
                    match lacks {
                        0 => {
                            write(&weave, &plan);
                            let left_out = marks().contains("S in/comes");
                            assert!(left_out && !stage.at.0.join("in").exists(), "{of}");
                            let status = git(&stage.at.0, &["status", "--porcelain"]);
                            assert_eq!(status, "M stays", "{of}");
                            undo(&weave);
                        }
                        _ => {
                            let went = weave.writer().write(&plan, &weave.typed("write")).this;
                            assert!(went.is_err(), "{of}: {went:?}");
                        }
                    }
                    assert_eq!((stage.state(), marks()), (before.clone(), marked.clone()));

                    let plan = planned_otherwise(&weave, &stage, OWN, otherwise).unwrap();
                    write(&weave, &plan);
                    assert_eq!(stage.name(), "new", "{of}");
                    assert_eq!(marks(), marked, "{of}");
                    let status = git(&stage.at.0, &["status", "--porcelain"]);
                    assert_eq!(status, "M stays", "{of}");
                    undo(&weave);
                    assert_eq!((stage.state(), marks()), (before.clone(), marked.clone()));
                }
            }
        }
    }

    #[test]
    fn a_stopped_git_operation_keeps_a_checkout_where_it_is_though_no_file_is_written() {
        let whole: (usize, Does<'_>) = (0, &|_| ());
        for (_, does) in IN_PART.into_iter().chain([whole]) {
            let (_dir, weave) = made();
            let stage = Stage::of(&weave, false);
            stage.set(Way::ToANewOne);
            does(&stage.at.0);
            let otherwise = as_edited(&stage);
            let head = stage.commit("HEAD");
            std::fs::write(stage.at.0.join(".git/MERGE_HEAD"), format!("{head}\n")).unwrap();
            for to in [OWN, OTHER] {
                let said = planned_otherwise(&weave, &stage, to, &otherwise).unwrap_err();
                assert_eq!(said, format!("{}: a merge is stopped in it", stage.at));
                let now = weave.writer().snapshot();
                let brought = now.why_not(&stage.at, &|draft| {
                    let (at, own) = (stage.at.clone(), stage.branch(OWN));
                    let (to, otherwise) = (stage.commit(to), otherwise.clone());
                    draft.brings_otherwise(at, own, to, Writable, &[], otherwise);
                });
                let said = brought.unwrap().to_string();
                assert_eq!(said, "a git operation is stopped there");
            }
        }
    }

    #[test]
    fn a_file_comes_to_be_in_conflict_where_the_checkout_switches_and_an_undo_ends_it() {
        let (_dir, weave) = made();
        let stage = Stage::of(&weave, false);
        stage.set(Way::ToANewOne);
        let text = |name: &str| {
            let id = git(&stage.at.0, &["rev-parse", &format!("{name}:changes")]);
            let mode = "100644".to_owned();
            Some(Tracked { mode, id })
        };
        let otherwise = Otherwise {
            conflicts: [(
                "changes".into(),
                ([text(OWN), text(OWN), text(OTHER)], text(OWN)),
            )]
            .into(),
            ..Otherwise::default()
        };
        let stands = || {
            let listed = ["ls-files", "-s"];
            (
                git(&stage.at.0, &["status", "-b", "--porcelain"]),
                git(&stage.at.0, &listed),
            )
        };
        let before = stands();
        let plan = planned_otherwise(&weave, &stage, OTHER, &otherwise).unwrap();
        let writer = weave.writer();
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        let (status, _) = stands();
        assert!(status.contains("UU changes"), "{status}");
        assert_eq!(stage.commit("HEAD"), stage.commit(OTHER));
        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap();
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
        assert_eq!(stands(), before);
    }

    #[test]
    fn what_is_staged_in_the_way_is_named_with_a_line_that_shows_it() {
        let stages = |at: &Path, text: &str| {
            std::fs::write(at.join("changes"), text).unwrap();
            git(at, &["add", "changes"]);
        };
        let ways: [Does<'_>; 3] = [&|at| stages(at, "other"), &|at| stages(at, "mine"), &|at| {
            drop(git(at, &["rm", "-q", "--cached", "changes"]))
        }];
        for does in ways {
            let (_dir, weave) = made();
            let stage = Stage::of(&weave, true);
            stage.set(Way::ToAnother);
            does(&stage.at.0);
            let now = weave.writer().snapshot();
            let (own, other) = (stage.leaves(Way::ToAnother), stage.on(Way::ToAnother));
            let switched = why_not_switched(&now, &stage, &own, &other);
            let to = stage.commit(OTHER);
            let brought = now.why_not(&stage.at, &|draft| {
                draft.brings(stage.at.clone(), own.clone(), to.clone(), Writable, &[]);
            });
            assert_eq!(switched, brought);
            let said = brought.unwrap().to_string();
            let told = "changes: it has something staged that isn't committed yet. To look at it: ";
            let run = said.strip_prefix(told).unwrap();
            let shown = crate::test_env::command("sh").args(["-c", run]).output();
            let shown = String::from_utf8(shown.unwrap().stdout).unwrap();
            assert!(shown.contains("-own"), "{run}: {shown}");
        }
    }

    #[test]
    fn a_branch_that_is_not_as_the_call_has_it_is_refused_by_name() {
        let (dir, weave) = made();
        let stage = Stage::of(&weave, false);
        stage.set(Way::ToAnother);
        let place = dir.path().join("elsewhere");
        let place = place.to_str().unwrap();
        git(
            &stage.at.0,
            &["worktree", "add", "-q", "-b", "taken", place, OTHER],
        );
        let own = HeadAt::from(stage.branch(OWN));
        let to = stage.commit(OTHER);
        let other = || On::Standing(stage.branch(OTHER));
        let forward = |branch, to| On::Forward(stage.branch(branch), stage.commit(to));
        for (leaves, on, why) in [
            (&own, On::Standing(stage.branch("taken")), "is in use in"),
            (&own, On::New(stage.branch(OTHER), to), "is there already"),
            (&own, On::Standing(stage.branch("nowhere")), "isn't there"),
            (&own, On::Standing(stage.branch(OWN)), "for itself"),
            (&own, forward("nowhere", OTHER), "isn't there"),
            (&own, forward("taken", OTHER), "is in use in"),
            (&own, forward(OTHER, OWN), "isn't built on"),
            (&HeadAt::from(stage.branch(OTHER)), other(), "for itself"),
            (
                &HeadAt::from(stage.branch("main")),
                other(),
                "isn't checked out in",
            ),
            (
                &HeadAt::Lone(stage.store.clone()),
                other(),
                "is on a branch",
            ),
        ] {
            let Planned::Refused(said) = planned(&weave, &stage, leaves, &on) else {
                panic!("{why}: it was planned");
            };
            assert!(said.contains(why), "{said}");
        }
        let ways = [
            (Way::ToAnother, OTHER),
            (Way::ToANewOne, "new"),
            (Way::ToAnotherAsOwnMoves, OWN),
        ];
        for ((way, twice), is_first) in ways.into_iter().flat_map(|of| [(of, false), (of, true)]) {
            let both = crate::plan::planned(&weave.writer().snapshot(), &|_, mut draft| {
                let moves = |draft: &mut Draft<CommitId>| {
                    let at = RefAt::Branch(stage.branch(twice));
                    draft.moves(at, Some(stage.commit("own~")));
                };
                if is_first {
                    moves(&mut draft);
                }
                stage.switches(way, &mut draft);
                if !is_first {
                    moves(&mut draft);
                }
                Ok(Planned::Plan(draft))
            });
            let both = both.unwrap();
            assert!(
                matches!(&both, Planned::Refused(why) if why.contains("two ends")),
                "{way:?}, {twice}: {both:?}"
            );
        }
    }

    #[test]
    fn no_other_checkout_change_shares_the_branch_that_one_leaves() {
        let (_dir, weave) = made();
        let stage = Stage::of(&weave, true);
        stage.set(Way::ToAnother);
        let at = CheckoutAt(weave.dir.join("made"));
        let calls: [Calls<'_>; 2] = [
            &|draft| {
                let (at, own) = (stage.at.clone(), stage.branch(OWN));
                draft.brings(at, own, stage.commit("own~"), Writable, &[]);
            },
            &|draft| {
                draft.makes_checkout(NewCheckout {
                    at: at.clone(),
                    on: On::Standing(stage.branch(OWN)),
                    bit: Writable,
                    submodules: false,
                });
            },
        ];
        for (n, call) in calls.into_iter().enumerate() {
            let both = crate::plan::planned(&weave.writer().snapshot(), &|_, mut draft| {
                stage.switches(Way::ToAnother, &mut draft);
                call(&mut draft);
                Ok(Planned::Plan(draft))
            });
            assert!(matches!(both.unwrap(), Planned::Refused(_)), "{n}");
        }
    }

    fn taken_back(weave: &Weave) -> Result<Plan, NoneBack> {
        let writer = weave.writer();
        let kept = writer.finished(&weave.store("a")).unwrap();
        writer.taking_back(kept[0].as_ref().unwrap()).unwrap()
    }

    #[test]
    fn a_checkout_leaves_a_branch_that_another_is_on_comes_back_and_goes_again() {
        for way in [Way::OntoNone, Way::ToAnother, Way::ToANewOne] {
            let (_dir, weave) = made();
            let stage = Stage::of(&weave, true);
            stage.set(way);
            stage.shares_own(&weave);
            let other = Stage {
                at: CheckoutAt(weave.dir.join("a")),
                ..stage.clone()
            };
            let (before, others) = (stage.state(), other.state());
            let plan = weave.plan(|draft| stage.switches(way, draft));
            write(&weave, &plan);
            let went = stage.state();
            assert_eq!(stage.name(), way.comes_to().unwrap_or("HEAD"), "{way:?}");
            assert_eq!(other.name(), OWN, "{way:?}");

            undo(&weave);
            assert_eq!(stage.state(), before, "{way:?}");
            assert_eq!(other.state(), others, "{way:?}");

            undo(&weave);
            assert_eq!(stage.state(), went, "{way:?}");
        }
    }

    #[test]
    fn who_takes_a_branch_that_others_were_on_after_it_was_left_keeps_the_undo_from_it() {
        let (dir, weave) = made();
        let stage = Stage::of(&weave, true);
        stage.set(Way::ToAnother);
        stage.shares_own(&weave);
        write(
            &weave,
            &weave.plan(|draft| stage.switches(Way::ToAnother, draft)),
        );
        let taken = dir.path().join("taken");
        let takes = ["worktree", "add", "-q", "--force", taken.to_str().unwrap()];
        git(&stage.at.0, &[&takes[..], &[OWN]].concat());

        let Err(NoneBack::For(not_back)) = taken_back(&weave) else {
            panic!("it goes back");
        };

        let why = &not_back[0].why;
        let is_it = matches!(why, WhyNotBack::InUse(_, by) if by.0.ends_with("taken"));
        assert!(is_it && not_back.len() == 1, "{not_back:?}");
    }

    #[test]
    fn a_branch_that_another_is_on_is_not_moved_as_a_checkout_leaves_it() {
        let (_dir, weave) = made();
        let stage = Stage::of(&weave, true);
        let way = Way::ToAnotherAsOwnMoves;
        stage.set(way);
        stage.shares_own(&weave);
        let before = stage.state();
        let plan = weave.plan(|draft| stage.switches(way, draft));

        let went = weave.writer().write(&plan, &weave.typed("write")).this;

        let why = went.unwrap_err().to_string();
        assert!(why.contains("is in use in"), "{why}");
        assert_eq!(stage.state(), before);
    }

    #[test]
    fn checkouts_of_one_store_switch_in_one_plan_and_none_to_what_another_leaves() {
        let (_dir, weave) = made();
        let stage = Stage::of(&weave, true);
        stage.set(Way::ToANewOne);
        let second = Stage {
            at: CheckoutAt(weave.dir.join("second")),
            store: stage.store.clone(),
        };
        let place = second.at.0.to_str().unwrap();
        let add = ["worktree", "add", "-q", "-b", "second", place, OTHER];
        git(&stage.at.0, &add);
        let goes = |of: &Stage, leaves: &str, on: On| {
            let (at, leaves) = (of.at.clone(), of.branch(leaves));
            move |draft: &mut Draft<CommitId>| {
                draft.switches(at.clone(), leaves.clone(), on.clone(), Writable);
            }
        };
        let to_new = |name: &str, to: &str| On::New(stage.branch(name), stage.commit(to));
        let takes = goes(&stage, OWN, On::Standing(stage.branch("second")));
        let leaves = goes(&second, "second", to_new("new", OWN));
        let orders: [[Calls<'_>; 2]; 2] = [[&takes, &leaves], [&leaves, &takes]];
        for (n, order) in orders.into_iter().enumerate() {
            let both = crate::plan::planned(&weave.writer().snapshot(), &|_, mut draft| {
                order.iter().for_each(|call| call(&mut draft));
                Ok(Planned::Plan(draft))
            });
            let Planned::Refused(why) = both.unwrap() else {
                panic!("{n}: it was planned");
            };
            let names_both = why.contains("branch second in") && why.contains("is in use in");
            assert!(names_both, "{n}: {why}");
        }

        let states = || [&stage, &second].map(Stage::state);
        let before = states();
        let plan = weave.plan(|draft| {
            goes(&stage, OWN, to_new("new", OTHER))(draft);
            goes(&second, "second", to_new("newer", OWN))(draft);
        });
        write(&weave, &plan);
        let is = [&stage, &second].map(|of| (of.name(), of.commit("HEAD")));
        let to = [("new", OTHER), ("newer", OWN)];
        let to = to.map(|(name, at)| (name.to_owned(), stage.commit(at)));
        assert_eq!(is, to);
        undo(&weave);
        assert_eq!(states(), before);
    }

    #[test]
    fn a_branch_goes_with_the_checkout_that_leaves_it_and_both_come_back() {
        let (_dir, weave) = made();
        let stage = Stage::of(&weave, false);
        stage.set(Way::ToANewOne);
        let before = stage.state();
        let plan = weave.plan(|draft| {
            stage.switches(Way::ToANewOne, draft);
            draft.moves(stage.own(), None);
        });
        write(&weave, &plan);
        assert_eq!(stage.name(), "new");
        assert!(!stage.branches().contains("own "), "{}", stage.branches());
        undo(&weave);
        assert_eq!(stage.state(), before);
    }

    #[test]
    fn a_branch_that_moved_since_it_was_planned_to_go_back_keeps_all_where_it_is() {
        let commits = |stage: &Stage| {
            git(
                &stage.at.0,
                &["commit", "-q", "--allow-empty", "-m", "theirs"],
            );
        };
        for way in [Way::ToAnotherAsOwnMoves, Way::ToANewOneAsOwnMoves] {
            let (_dir, weave) = made();
            let stage = Stage::of(&weave, true);
            stage.set(way);
            let plan = weave.plan(|draft| stage.switches(way, draft));
            commits(&stage);
            let before = stage.state();
            let went = weave.writer().write(&plan, &weave.typed("write")).this;
            assert!(matches!(went, Err(NotWritten::Moved(_))), "{went:?}");
            assert_eq!(stage.state(), before, "{way:?}");
        }
    }

    #[test]
    fn a_commit_that_a_person_puts_on_a_branch_that_goes_back_stays_on_it() {
        let adds = |stage: &Stage| {
            let on_top = ["commit-tree", "-p", OWN, "-m", "theirs", "own^{tree}"];
            let on_top = git(&stage.at.0, &on_top);
            may(stage, &["update-ref", "refs/heads/own", &on_top])
        };
        for way in [Way::ToAnotherAsOwnMoves, Way::ToANewOneAsOwnMoves] {
            at_every_pause(way, &adds, &|_| true, &|stage, went, of| {
                let says = git(&stage.at.0, &["log", "-1", "--format=%s", OWN]);
                assert_eq!(says == "theirs", !of.contains("(None)"), "{of}");
                let comes_to = if went { way.comes_to().unwrap() } else { OWN };
                assert_eq!(stage.name(), comes_to, "{of}");
                assert_eq!(git(&stage.at.0, &["status", "--porcelain"]), "", "{of}");
                let new = stage.branches().contains("new ");
                assert_eq!(new, went && comes_to == "new", "{of}");
            });
        }
    }

    #[test]
    fn a_commit_that_only_its_head_leads_to_is_named_unless_its_new_branch_has_it() {
        let (_dir, weave) = made();
        let stage = Stage::of(&weave, false);
        stage.set(Way::OntoStanding);
        let why = |on: &On| {
            let leaves = HeadAt::Lone(stage.store.clone());
            let now = weave.writer().snapshot();
            why_not_switched(&now, &stage, &leaves, on)
        };
        let other = On::Standing(stage.branch(OTHER));
        assert_eq!(why(&other), None);
        git(
            &stage.at.0,
            &["commit", "-q", "--allow-empty", "-m", "alone"],
        );
        let alone = stage.commit("HEAD");
        let is_left = Some(WhyNot::Leaves(alone.clone()));
        assert_eq!(why(&other), is_left);
        let brought = |to: &CommitId| {
            let now = weave.writer().snapshot();
            now.why_not(&stage.at, &|draft| {
                let head = HeadAt::Lone(stage.store.clone());
                draft.brings(stage.at.clone(), head, to.clone(), Writable, &[]);
            })
        };
        assert_eq!(brought(&stage.commit(OTHER)), is_left);
        let elsewhere = weave.dir.join("elsewhere");
        let elsewhere = ["worktree", "add", "-q", elsewhere.to_str().unwrap(), "HEAD"];
        git(&stage.at.0, &[&elsewhere[..], &["--detach"]].concat());
        assert_eq!(brought(&stage.commit(OTHER)), is_left);
        let on_top = ["commit-tree", "-p", "HEAD", "-m", "on top", "other^{tree}"];
        let on_top = CommitId::parse(&git(&stage.at.0, &on_top)).unwrap();
        assert_eq!(brought(&on_top), None);
        assert_eq!(why(&On::New(stage.branch("new"), alone.clone())), None);
        git(
            &stage.at.0,
            &["update-ref", "refs/remotes/origin/pin", "HEAD"],
        );
        assert_eq!(why(&other), None);
        git(
            &stage.at.0,
            &["update-ref", "-d", "refs/remotes/origin/pin"],
        );

        write(
            &weave,
            &weave.plan(|draft| stage.switches(Way::OntoStanding, draft)),
        );
        git(&stage.at.0, &["reflog", "expire", "--expire=now", "--all"]);
        git(&stage.at.0, &["gc", "-q", "--prune=now"]);
        undo(&weave);
        assert_eq!(stage.commit("HEAD"), alone);
    }

    /// Their deed is done before each effect in turn. `is_right` is told whether the
    /// run went through.
    fn at_every_pause(
        way: Way,
        does: &dyn Fn(&Stage) -> bool,
        counts: &dyn Fn(&str) -> bool,
        is_right: &dyn Fn(&Stage, bool, &str),
    ) {
        let (_dir, template) = made();
        Stage::of(&template, true).set(way);
        let mut done = 0;
        for moment in 1.. {
            let dir = crate::tempdir().unwrap();
            let weave = template.copied(&dir.path().join("weave"));
            let stage = Stage::of(&weave, true);
            let plan = weave.plan(|draft| stage.switches(way, draft));
            let (reached, did) = (Cell::new(false), Cell::new(None));
            let watch = Before(|n: usize, what: &str| {
                if n == moment {
                    reached.set(true);
                    if counts(what) {
                        did.set(does(&stage).then(|| what.to_owned()));
                    }
                }
            });
            let went = weave
                .watched(&watch)
                .write(&plan, &weave.typed("write"))
                .this;
            if !reached.get() {
                break;
            }
            let did = did.take();
            done += usize::from(did.is_some());
            let of = format!("{way:?}, effect {moment} ({did:?}): {went:?}");
            if did.is_none() {
                assert!(went.is_ok(), "{of}");
            }
            is_right(&stage, went.is_ok(), &of);
        }
        assert!(done > 3, "{way:?}: {done}");
    }

    fn may(stage: &Stage, args: &[&str]) -> bool {
        let mut git = crate::git::git_command_in_test();
        git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
        let out = git.args(args).current_dir(&stage.at.0).output().unwrap();
        out.status.success()
    }

    #[test]
    fn a_commit_of_a_persons_at_any_pause_has_no_text_of_one_branch_on_the_other() {
        for way in [Way::ToANewOne, Way::OntoNone, Way::ToANewOneAsOwnMoves] {
            let commits = ["commit", "-q", "--allow-empty", "-m", "theirs"];
            at_every_pause(
                way,
                &|stage| may(stage, &commits),
                &|_| true,
                &|stage, _, of| {
                    for (branch, has) in [(OWN, "own"), (OTHER, "other"), ("HEAD", "")] {
                        let text = git(&stage.at.0, &["show", &format!("{branch}:changes")]);
                        let alike = match branch {
                            "HEAD" if stage.name() == OWN => "own",
                            "HEAD" => "other",
                            _ => has,
                        };
                        assert_eq!(text, alike, "{branch}, {of}");
                    }
                    assert_eq!(git(&stage.at.0, &["status", "--porcelain"]), "", "{of}");
                },
            );
        }
    }

    #[test]
    fn a_git_switch_of_a_persons_at_any_pause_is_refused_or_theirs() {
        let theirs = ["switch", "-q", OTHER];
        at_every_pause(
            Way::ToANewOne,
            &|stage| may(stage, &theirs),
            &|_| true,
            &|stage, _, of| {
                let comes_to = if of.contains("(None)") { "new" } else { OTHER };
                assert_eq!(stage.name(), comes_to, "{of}");
                assert_eq!(git(&stage.at.0, &["status", "--porcelain"]), "", "{of}");
                let text = git(&stage.at.0, &["show", "own:changes"]);
                assert_eq!(text, "own", "{of}");
            },
        );
    }

    #[test]
    fn what_a_person_saves_at_any_moment_is_still_theirs() {
        // One in the way of what comes turns the run back, whatever the others are.
        for paths in [&["changes", "goes"][..], &["in/comes"]] {
            let saves = |stage: &Stage| {
                paths.iter().all(|path| {
                    let at = stage.at.0.join(path);
                    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
                    std::fs::write(at, "a person's").is_ok()
                })
            };
            at_every_pause(Way::ToAnother, &saves, &|_| true, &|stage, _, of| {
                for path in paths {
                    let text = std::fs::read_to_string(stage.at.0.join(path)).unwrap_or_default();
                    assert_eq!(text, "a person's", "{path}, {of}");
                }
            });
        }
    }

    /// Between the last look and git's own write nobody asks, as git doesn't.
    #[test]
    fn no_two_checkouts_come_to_be_on_one_branch_whenever_another_takes_it() {
        let takes = |stage: &Stage| {
            let place = stage.at.0.parent().unwrap().join("taken");
            may(
                stage,
                &["worktree", "add", "-q", place.to_str().unwrap(), OTHER],
            )
        };
        at_every_pause(
            Way::ToAnother,
            &takes,
            &|what| what != TURNS,
            &|stage, went, of| {
                let listed = git(&stage.at.0, &["worktree", "list", "--porcelain"]);
                let on_it = listed.lines().filter(|line| line.ends_with("heads/other"));
                assert_eq!(on_it.count(), 1, "{of}");
                assert_eq!(stage.name() == OTHER, went, "{of}");
                assert_eq!(git(&stage.at.0, &["status", "--porcelain"]), "", "{of}");
            },
        );
    }

    /// Once it has gone forward, theirs on top lets the run go neither on nor back.
    #[test]
    fn a_commit_that_a_person_puts_on_a_branch_that_goes_forward_stays_on_it() {
        let adds = |stage: &Stage| {
            let on_top = ["commit-tree", "-p", "new", "-m", "theirs", "new^{tree}"];
            let on_top = git(&stage.at.0, &on_top);
            may(stage, &["update-ref", "refs/heads/new", &on_top])
        };
        let is_right = |stage: &Stage, went: bool, of: &str| {
            let says = git(&stage.at.0, &["log", "-1", "--format=%s", "new"]);
            assert_eq!(says == "theirs", !of.contains("(None)"), "{of}");
            assert_eq!(stage.name() == "new", went, "{of}");
            if of.contains("Stuck") {
                assert!(of.contains("somebody went on from branch new"), "{of}");
            } else if !went {
                let status = git(&stage.at.0, &["status", "--porcelain"]);
                assert_eq!(status, "", "{of}");
            }
        };
        at_every_pause(Way::OntoForward, &adds, &|_| true, &is_right);
    }

    #[test]
    fn a_branch_that_is_there_already_goes_nowhere_and_none_goes_as_a_checkout_is_made() {
        let (_dir, weave) = made();
        let stage = Stage::of(&weave, true);
        stage.set(Way::OntoForward);
        git(&stage.at.0, &["branch", "-f", "new", OTHER]);
        let plan = weave.plan(|draft| stage.switches(Way::OntoForward, draft));
        assert!(
            matches!(plan.changes(), [Change::Checkout(it)] if it.switches()),
            "{plan}"
        );
        write(&weave, &plan);
        assert_eq!(
            (stage.name(), stage.commit("HEAD")),
            ("new".to_owned(), stage.commit(OTHER))
        );

        let at = CheckoutAt(weave.dir.join("made"));
        let why = weave
            .writer()
            .snapshot()
            .why_not(&at, &|draft: &mut Draft<CommitId>| {
                draft.makes_checkout(NewCheckout {
                    at: at.clone(),
                    on: On::Forward(stage.branch(OWN), stage.commit(OTHER)),
                    bit: Writable,
                    submodules: false,
                });
            });
        assert!(why.unwrap().to_string().contains("going forward"));
    }

    #[test]
    fn a_head_that_a_person_put_elsewhere_meanwhile_stays_there() {
        let puts = |stage: &Stage| {
            let main = ["symbolic-ref", "HEAD", "refs/heads/moves"];
            may(stage, &main)
        };
        for way in [Way::ToAnother, Way::OntoNew] {
            at_every_pause(way, &puts, &|what| what != TURNS, &|stage, went, of| {
                if !of.contains("(None)") {
                    assert_eq!(stage.name(), "moves", "{of}");
                    let text = std::fs::read_to_string(stage.at.0.join("changes")).unwrap();
                    assert_eq!(text, if went { "other" } else { "own" }, "{of}");
                }
            });
        }
    }

    #[test]
    fn an_undo_is_refused_where_what_it_goes_back_to_was_moved_or_taken() {
        let elsewhere = |stage: &Stage| {
            let place = stage.at.0.parent().unwrap().join("taken");
            assert!(may(
                stage,
                &["worktree", "add", "-q", place.to_str().unwrap(), OWN]
            ));
        };
        let moved = |stage: &Stage| {
            assert!(may(stage, &["update-ref", "refs/heads/own", OTHER]));
        };
        let gone_on = |stage: &Stage| assert!(may(stage, &["switch", "-q", "moves"]));
        let gone = |stage: &Stage| std::fs::remove_dir_all(&stage.at.0).unwrap();
        let bisects = |stage: &Stage| assert!(may(stage, &["bisect", "start"]));
        let ways: [&dyn Fn(&Stage); 5] = [&elsewhere, &moved, &gone_on, &gone, &bisects];
        for (n, does) in ways.into_iter().enumerate() {
            let (_dir, weave) = made();
            let stage = Stage::of(&weave, true);
            stage.set(Way::ToAnother);
            write(
                &weave,
                &weave.plan(|draft| stage.switches(Way::ToAnother, draft)),
            );
            does(&stage);
            let state = || stage.at.0.exists().then(|| stage.state());
            let before = state();
            let writer = weave.writer();
            let kept = writer.finished(&weave.store("a")).unwrap();
            let undo = writer.taking_back(kept[0].as_ref().unwrap()).unwrap();
            let Err(NoneBack::For(not_back)) = undo else {
                panic!("{n}: {undo:?}");
            };
            let why = &not_back[0].why;
            let is_it = match n {
                0 => matches!(why, WhyNotBack::InUse(_, by) if by.0.ends_with("taken")),
                1 => {
                    matches!(why, WhyNotBack::Moved(RefAt::Branch(at), Some(_)) if at.branch.as_str() == OWN)
                }
                2 => matches!(why, WhyNotBack::NotOn(_)),
                3 => matches!(why, WhyNotBack::Gone),
                _ => matches!(why, WhyNotBack::Stays(_)),
            };
            assert!(is_it && not_back.len() == 1, "{n}: {not_back:?}");
            assert_eq!(state(), before, "{n}: {not_back:?}");
        }
    }

    #[test]
    fn the_entry_says_what_a_checkout_was_on_and_came_to() {
        let (_dir, weave) = made();
        let stage = Stage::of(&weave, true);
        stage.set(Way::ToAnother);
        write(
            &weave,
            &weave.plan(|draft| stage.switches(Way::OntoNone, draft)),
        );
        let kept = weave.writer().finished(&weave.store("a")).unwrap();
        let [Change::Checkout(it)] = kept[0].as_ref().unwrap().changes() else {
            panic!("{kept:?}");
        };
        let ends = [&it.head.from, &it.head.to].map(|on| (on.branch.clone(), on.commit.clone()));
        let own = (Some(RawRefName::new(OWN)), stage.commit(OWN));
        assert_eq!(ends, [own, (None, stage.commit(OTHER))]);
    }
}
