//! The note of an operation: which branches a command handed to the VCS, to rebase, to
//! merge into or to pick onto, and where each stood first, which a ref holds. It stands
//! from before the first of them is started until the operation ends. Where each has got
//! to is not in it: the checkout tells.

use super::afterwards::Ground;
use super::snapshot::{checkout_named, folder_named};
use super::{Bytes, Commit, Content, Draft, FileAt, LeadsTo, Left, Snapshot};
use crate::op_state::{self, OpVerb};
use crate::state_file::{OwnFile, StateFile};
use crate::tree_path::TreePath;
use crate::vcs::{CommitId, Files, Kind, Looks, Midst, RawRefName, Start, Stop, Work};
use crate::whose::change::{CheckoutAt, RefAt, RootAt, StoreAt, Thing};
use crate::whose::facts::Unread;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;

const SCHEMA: u32 = op_state::OP_RECORD_SCHEMA + 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    schema: u32,
    release: String,
    #[serde(skip)]
    pub root: RootAt,
    pub id: String,
    pub started_at: String,
    pub verb: OpVerb,
    /// As they were typed, with the project among them.
    pub args: Vec<String>,
    pub target: Target,
    pub handed_over: Vec<HandedOver>,
}

/// What the branches are to take in, or for a cherry-pick the last of its commits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub branch: Option<RawRefName>,
    pub commit: CommitId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandedOver {
    /// From the workspace's root on.
    pub repo: PathBuf,
    pub branch: RawRefName,
    pub first: CommitId,
    /// Where the last start began.
    pub began: CommitId,
}

/// How a branch that was handed over stands now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stood {
    /// As before it was handed over.
    AtFirst,
    /// Nothing is open in its checkout, and it isn't where it was, or the checkout is
    /// on something else.
    MovedOn,
    /// What rwv started waits for a person.
    Ours(Stop, BTreeSet<TreePath>),
    /// What a person started does.
    Persons(Stop, BTreeSet<TreePath>),
    /// The VCS was ended in the middle and can't go on from there.
    CutShort,
}

fn note_of(root: &RootAt) -> OwnFile {
    let at = StateFile::OpRecord.in_dir(&folder_named(&root.0));
    at.only_rwv_writes().expect("nobody else writes the note")
}

impl Operation {
    pub fn new(root: RootAt, verb: OpVerb, args: Vec<String>, target: Target) -> Self {
        Self {
            schema: SCHEMA,
            release: env!("CARGO_PKG_VERSION").to_owned(),
            root,
            id: crate::writer::new_id(),
            started_at: op_state::utc_now_rfc3339(),
            verb,
            args,
            target,
            handed_over: Vec::new(),
        }
    }

    /// The one that is open in the workspace at `root`.
    pub fn of(asking: &Snapshot<'_>, root: &RootAt) -> anyhow::Result<Option<Self>> {
        let note = note_of(root);
        let at = StateFile::OpRecord.in_dir(&folder_named(&root.0));
        let stands = asking.content_of(&FileAt::Own(note));
        let text = match stands.map_err(|it| {
            let why = crate::writer::why_unread(&it);
            crate::untokened!(EnvironmentPassthrough, "{why}")
        })? {
            None => return Ok(None),
            Some(Content::Text(Bytes(text))) => String::from_utf8_lossy(&text).into_owned(),
            Some(Content::Link(_) | Content::Digest(_)) => String::new(),
        };
        op_state::refuse_other_schema(&at, &text, SCHEMA)?;
        let read: Self = serde_json::from_str(&text)
            .map_err(|e| op_state::unreadable_record(&at, &format!("it doesn't read: {e:#}")))?;
        let root = root.clone();
        Ok(Some(Self { root, ..read }))
    }

    pub fn checkout(&self, it: &HandedOver) -> CheckoutAt {
        CheckoutAt(self.root.0.join(&it.repo))
    }

    /// The ref that holds where `branch` of `store` stood first.
    pub fn first_tip(&self, store: &StoreAt, branch: &RawRefName) -> RefAt {
        RefAt::Other {
            store: store.clone(),
            spelled: crate::git::first_tip_ref(&self.id, branch),
        }
    }

    pub fn continues(&self) -> String {
        op_state::resume_command_at(self.verb, &self.root.0)
    }

    pub fn stands(&self, asking: &Snapshot<'_>, it: &HandedOver) -> Result<Stood, Unread> {
        let at = self.checkout(it);
        let midst = asking.midst(&at, &Looks::AT_NONE)?;
        let target = &self.target.commit;
        let start = |does| Start {
            at: at.clone(),
            store: midst.store.clone(),
            branch: it.branch.clone(),
            from: it.began.clone(),
            does,
        };
        let (onto, base) = (target.clone(), it.first.clone());
        let ours = [
            Work::Rebase { onto, base },
            Work::Merge {
                with: target.clone(),
                message: String::new(),
            },
        ];
        let has_open = !midst.unresolved.is_empty() || {
            let written = asking.written_by(&midst.store, &it.first, target)?;
            !midst.staged.is_disjoint(&written)
        };
        let is_on_it = midst.on.as_ref() == Some(&it.branch);
        Ok(match midst.stop {
            Some(stop) => {
                let began_there = stop.began.as_ref() == Some(&it.began);
                let picks = stop.kind == Kind::Pick
                    && match stop.at.first() {
                        Some(at) => began_there || at == target,
                        None => began_there && !has_open,
                    };
                let is_cut = stop.at.is_empty()
                    && began_there
                    && stop.onto.as_ref().is_none_or(|onto| onto == target);
                match ours.into_iter().any(|does| start(does).stops_as(&stop)) || picks {
                    true => Stood::Ours(stop, midst.unresolved),
                    false if is_cut => Stood::CutShort,
                    false => Stood::Persons(stop, midst.unresolved),
                }
            }
            None if has_open => Stood::CutShort,
            None if is_on_it && midst.at.as_ref() == Some(&it.first) => Stood::AtFirst,
            None => Stood::MovedOn,
        })
    }

    /// Whether everything that was handed over was taken back by a person, so that the
    /// next command may end it. A `git cherry-pick --skip` leaves the same behind.
    pub fn ended_by_itself(&self, asking: &Snapshot<'_>) -> Result<bool, Unread> {
        for it in &self.handed_over {
            if self.stands(asking, it)? != Stood::AtFirst {
                return Ok(false);
            }
        }
        Ok(self.verb != OpVerb::CherryPick)
    }
}

/// What keeps the VCS from beginning where a checkout stands so.
fn in_the_way(it: &Start, midst: &Midst) -> Option<String> {
    let first = |paths: &BTreeSet<TreePath>, why: &str| {
        let path = paths.first()?;
        let more = match paths.len() - 1 {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        Some(format!("{path}{more} {why}"))
    };
    if midst.on.as_ref() != Some(&it.branch) {
        return Some(format!("it isn't on {}", it.branch));
    }
    if midst.at.as_ref() != Some(&it.from) {
        return Some(format!(
            "{} isn't at {} any more",
            it.branch,
            it.from.short()
        ));
    }
    let stop = midst.stop.as_ref();
    stop.map(|stop| format!("a {} is stopped in it", stop.name()))
        .or_else(|| first(&midst.unresolved, "in conflict"))
        .or_else(|| first(&midst.staged, "marked for the next commit"))
        .or_else(|| first(&midst.edited, "edited and not committed"))
        .or_else(|| first(&midst.untracked, "not tracked, and git would write there"))
}

impl Snapshot<'_> {
    /// The paths that are written where `target` comes to a branch that is at `first`.
    pub(super) fn written_by(
        &self,
        store: &StoreAt,
        first: &CommitId,
        target: &CommitId,
    ) -> Result<BTreeSet<TreePath>, Unread> {
        let [first, target] = [first, target].map(|of| Files::Of(of.clone()));
        Ok(self.brings(store, &first, &target)?.into_keys().collect())
    }
}

impl<C: LeadsTo> Draft<C> {
    /// Have the VCS make each of `starts` once `operation` says that it's of it. A
    /// branch it has already keeps its first tip. One that something is in the way of is
    /// [`left`](Self::left).
    pub fn hands_over(
        &mut self,
        asking: &Snapshot<'_>,
        operation: &Operation,
        starts: Vec<Start>,
    ) -> Result<Result<(), String>, Unread> {
        let mut operation = operation.clone();
        let note = FileAt::Own(note_of(&operation.root));
        match Operation::of(asking, &operation.root) {
            Ok(Some(open)) if open.id != operation.id => {
                return Ok(Err(format!("`{}` is still open", open.continues())));
            }
            Ok(_) => {}
            Err(why) => return Ok(Err(format!("{why:#}"))),
        }
        let mut goes = Vec::new();
        for it in starts {
            let written = asking.written_by(&it.store, &it.from, &operation.target.commit)?;
            let looks = Looks {
                edited: match it.does {
                    Work::Rebase { .. } => None,
                    Work::Merge { .. } | Work::Pick { .. } => Some(written.clone()),
                },
                untracked: Some(written),
            };
            let branch = RefAt::Branch(it.branch_at());
            let at = checkout_named(&it.at);
            let mut others = asking.in_use(&branch)?;
            others.retain(|other| *other != at);
            let others = others.first();
            let why = others.map(|other| format!("{other} is on its branch too"));
            let why = why.or(in_the_way(&it, &asking.midst(&at, &looks)?));
            if let Some(why) = why {
                let thing = Thing::Checkout(at);
                self.left.push(Left { thing, why });
                continue;
            }
            let root = folder_named(&operation.root.0);
            let Ok(repo) = at.0.strip_prefix(&root).map(PathBuf::from) else {
                return Ok(Err(format!(
                    "{at} isn't in the workspace at {}",
                    root.display()
                )));
            };
            let mut handed = operation.handed_over.iter_mut();
            match handed.find(|one| one.repo == repo && one.branch == it.branch) {
                Some(one) => one.began = it.from.clone(),
                None => {
                    let first = C::of(Commit::There(it.from.clone()));
                    self.moves(operation.first_tip(&it.store, &it.branch), first);
                    operation.handed_over.push(HandedOver {
                        repo,
                        branch: it.branch.clone(),
                        first: it.from.clone(),
                        began: it.from.clone(),
                    });
                }
            }
            goes.push(it);
        }
        if goes.is_empty() {
            return Ok(Ok(()));
        }
        let written = match serde_json::to_string_pretty(&operation) {
            Ok(written) => written,
            Err(e) => return Ok(Err(format!("the operation can't be noted: {e:#}"))),
        };
        let written = Content::Text(Bytes((written + "\n").into_bytes()));
        let by_hand = operation.continues();
        for it in goes {
            let is_noted = vec![Ground::Written(note.thing())];
            self.starts(it, &by_hand, is_noted);
        }
        self.writes(note, Some(written));
        Ok(Ok(()))
    }

    /// Have nothing of `operation` stay: its note goes, and what held the first tips.
    pub fn ends(&mut self, asking: &Snapshot<'_>, operation: &Operation) -> Result<(), Unread> {
        self.writes(FileAt::Own(note_of(&operation.root)), None);
        for it in &operation.handed_over {
            let store = asking
                .midst(&operation.checkout(it), &Looks::AT_NONE)?
                .store;
            self.moves(operation.first_tip(&store, &it.branch), None);
        }
        Ok(())
    }
}

#[cfg(unix)]
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::plan::led_back::Back;
    use crate::plan::{planned, Plan, Planned};
    use crate::writer::afterwards::{After, Did};
    use crate::writer::effects::SeesEach;
    use crate::writer::on_disk::sample::{git, has_in_store, Weave};
    use crate::writer::stopped::tests::{git_ends, write, Op, Stopped};
    use crate::writer::Ended;
    use std::path::Path;

    struct Before<F: Fn(&str)>(F);

    impl<F: Fn(&str)> SeesEach for Before<F> {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            (self.0)(what);
        }

        fn after(&self, _: usize) {}
    }

    impl Op {
        fn verb(self) -> OpVerb {
            match self {
                Self::Rebase | Self::Merge => OpVerb::Sync,
                Self::Pick | Self::Picks => OpVerb::CherryPick,
            }
        }
    }

    pub(crate) fn root(weave: &Weave) -> RootAt {
        RootAt(weave.dir.clone())
    }

    pub(crate) fn open(weave: &Weave) -> Option<Operation> {
        let writer = weave.writer();
        Operation::of(&writer.snapshot(), &root(weave)).unwrap()
    }

    fn made(planned: Result<Planned<Plan>, Unread>) -> Plan {
        match planned.unwrap() {
            Planned::Plan(plan) => plan,
            other => panic!("{other:?}"),
        }
    }

    pub(crate) fn operation(weave: &Weave, commit: CommitId) -> Operation {
        let branch = Some(RawRefName::new("target"));
        let args = vec!["--project".to_owned()];
        let target = Target { branch, commit };
        Operation::new(root(weave), OpVerb::Sync, args, target)
    }

    pub(crate) fn hands_over(weave: &Weave, stage: &Stopped, op: Op) -> Plan {
        let new = || Operation {
            verb: op.verb(),
            ..operation(weave, stage.target(op))
        };
        let operation = open(weave).unwrap_or_else(new);
        let writer = weave.writer();
        made(planned(&writer.snapshot(), &|asking, mut draft| {
            let start = vec![stage.start(op)];
            draft.hands_over(asking, &operation, start)?.unwrap();
            Ok(Planned::Plan(draft))
        }))
    }

    fn written(weave: &Weave, plan: &Plan) -> Vec<After> {
        ended(weave, plan).afterwards
    }

    fn ended(weave: &Weave, plan: &Plan) -> Ended {
        assert_eq!(plan.left(), []);
        let writer = weave.writer();
        let ended = writer
            .write(plan, &weave.typed("sync"))
            .this
            .unwrap()
            .unwrap();
        writer.told(&ended).unwrap();
        ended
    }

    /// The way back whole, and the end of the operation with it.
    pub(crate) fn aborts(weave: &Weave) {
        let operation = open(weave).unwrap();
        for _ in 0..2 {
            let whole = std::cell::Cell::new(true);
            let writer = weave.writer();
            let plan = made(planned(&writer.snapshot(), &|asking, mut draft| {
                let keeps = crate::git::kept_texts();
                whole.set(true);
                for it in &operation.handed_over {
                    let back = draft.leads_back(asking, keeps, &operation, it)?;
                    whole.set(whole.get() && back == Back::Whole);
                }
                if whole.get() {
                    draft.ends(asking, &operation)?;
                }
                Ok(Planned::Plan(draft))
            }));
            let ended = weave.writer().write(&plan, &weave.typed("abort"));
            ended.this.unwrap();
            if whole.get() {
                return;
            }
        }
        panic!("it isn't back");
    }

    fn stood(weave: &Weave) -> Stood {
        let operation = open(weave).unwrap();
        let writer = weave.writer();
        let [it] = &operation.handed_over[..] else {
            panic!("{operation:?}");
        };
        operation.stands(&writer.snapshot(), it).unwrap()
    }

    fn ended_by_itself(weave: &Weave) -> bool {
        let writer = weave.writer();
        let operation = open(weave).unwrap();
        operation.ended_by_itself(&writer.snapshot()).unwrap()
    }

    fn first_tips(stage: &Stopped) -> String {
        git(&stage.at.0, &["for-each-ref", "refs/rwv/pre-op"])
    }

    fn is_all_gone(weave: &Weave, stage: &Stopped) {
        assert_eq!(open(weave), None);
        assert_eq!(first_tips(stage), "");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    fn each(ops: &[Op], test: impl Fn(&Weave, &Stopped, Op)) {
        for storage in crate::git::ref_storages() {
            for (n, op) in ops.iter().enumerate() {
                let dir = crate::tempdir().unwrap();
                let weave = Weave::make(&dir.path().join("weave"), storage);
                let stage = Stopped::of(&weave, n % 2 == 0);
                stage.branches();
                test(&weave, &stage, *op);
            }
        }
    }

    /// A hook of the checkout's store.
    fn hook(stage: &Stopped, name: &str, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        let at = &stage.at.0;
        let hooks = git(
            at,
            &["rev-parse", "--path-format=absolute", "--git-path", "hooks"],
        );
        let hook = Path::new(&hooks).join(name);
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::write(&hook, format!("#!/bin/sh\n{text}\n")).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn a_branch_that_is_handed_over_stops_and_is_noted_with_where_it_stood_first() {
        each(&Op::ALL, |weave, stage, op| {
            let ended = ended(weave, &hands_over(weave, stage, op));
            assert!(!ended.began_nothing());
            let did = ended.afterwards;
            assert_eq!(did.len(), 1);
            assert_eq!(did[0].did, Did::Done, "{op:?}");
            let operation = open(weave).unwrap();
            assert_eq!(operation.verb, op.verb());
            assert_eq!(operation.args, ["--project"]);
            assert_eq!(operation.handed_over, [stage.handed_over(weave)]);
            let held = operation.first_tip(&stage.branch("own").store, &stage.branch("own").branch);
            let writer = weave.writer();
            let held = writer.snapshot().tip(&held).unwrap();
            assert_eq!(held, Some(Commit::There(stage.commit("first-tip"))));
            let unresolved = BTreeSet::from(["both".into()]);
            let stop = stage.stop(weave).unwrap();
            assert_eq!(stood(weave), Stood::Ours(stop, unresolved), "{op:?}");
            assert!(!ended_by_itself(weave));
            aborts(weave);
            is_all_gone(weave, stage);
            assert_eq!(stage.commit("own"), stage.commit("first-tip"));
            assert_eq!(git(&stage.at.0, &["status", "--porcelain"]), "");
        });
    }

    #[test]
    fn what_git_ends_without_a_question_has_begun_too() {
        each(&Op::ALL, |weave, stage, op| {
            git(&stage.at.0, &["switch", "-q", "own"]);
            git(&stage.at.0, &["reset", "-q", "--hard", "first-tip~2"]);
            git(&stage.at.0, &["branch", "-q", "-f", "first-tip"]);
            let did = written(weave, &hands_over(weave, stage, op));
            assert_eq!(did[0].did, Did::Done, "{op:?}");
            assert_eq!(stood(weave), Stood::MovedOn);
            aborts(weave);
            is_all_gone(weave, stage);
            assert_eq!(stage.commit("own"), stage.commit("first-tip"));
        });
    }

    /// Each command git runs for these asks a hook of its own whether it may.
    #[test]
    fn one_that_git_does_not_begin_is_named_with_gits_words_and_ends_by_itself() {
        each(&[Op::Rebase], |weave, stage, op| {
            hook(stage, "pre-rebase", "echo not today >&2; exit 1");
            let ended = ended(weave, &hands_over(weave, stage, op));
            assert!(ended.began_nothing());
            let did = ended.afterwards;
            let [After {
                act,
                did: Did::Not(why),
                ..
            }] = &did[..]
            else {
                panic!("{did:?}");
            };
            assert!(why.contains("not today"), "{why}");
            assert!(act.by_hand.ends_with("sync --continue"), "{act:?}");
            assert_eq!(stood(weave), Stood::AtFirst);
            assert!(ended_by_itself(weave));
            aborts(weave);
            is_all_gone(weave, stage);
        });
    }

    /// Of a single pick or a merge nothing in git says then that there was one.
    #[test]
    fn a_git_that_is_killed_in_the_middle_is_named_and_led_back() {
        let kills = |nth: usize| {
            format!(
                "n=$(git rev-parse --absolute-git-dir)/times; echo >>\"$n\"; \
                 [ $(wc -l <\"$n\") != {nth} ] || kill -9 $PPID"
            )
        };
        each(&Op::ALL, |weave, stage, op| {
            let git_dir = git(&stage.at.0, &["rev-parse", "--absolute-git-dir"]);
            let git_dir = Path::new(&git_dir);
            let mut cut_short = 0;
            for nth in 1..4 {
                hook(stage, "post-index-change", &kills(nth));
                let did = written(weave, &hands_over(weave, stage, op));
                hook(stage, "post-index-change", "exit 0");
                for left in ["times", "index.lock"] {
                    let _ = std::fs::remove_file(git_dir.join(left));
                }
                let at = format!("{op:?}, time {nth}: {did:?}");
                match (stood(weave), &did[0].did) {
                    (Stood::CutShort, Did::Unknown(_)) => cut_short += 1,
                    (Stood::AtFirst, Did::Not(_)) | (Stood::Ours(..), Did::Done) => {}
                    (stood, _) => panic!("{stood:?}, {at}"),
                }
                aborts(weave);
                is_all_gone(weave, stage);
                assert_eq!(stage.commit("own"), stage.commit("first-tip"), "{at}");
                let status = git(&stage.at.0, &["status", "--porcelain"]);
                assert_eq!(status, "", "{at}");
            }
            assert!(cut_short > 0, "{op:?}");
        });
    }

    #[test]
    fn a_branch_that_is_handed_over_again_goes_back_to_where_it_stood_first() {
        each(&[Op::Merge, Op::Rebase], |weave, stage, op| {
            let at = &stage.at.0;
            assert_eq!(
                written(weave, &hands_over(weave, stage, Op::Merge))[0].did,
                Did::Done
            );
            write(at, &[("both", "answer\n")]);
            git(at, &["add", "both"]);
            git(at, &["commit", "-q", "--no-edit"]);
            assert_eq!(stood(weave), Stood::MovedOn);
            let answered = stage.commit("own");
            git(at, &["branch", "-q", "-f", "target", "base"]);
            git(at, &["switch", "-q", "target"]);
            write(at, &[("both", "later\n")]);
            git(at, &["commit", "-q", "-am", "later"]);
            git(at, &["switch", "-q", "own"]);
            let again = ended(weave, &hands_over(weave, stage, op));
            assert_eq!(again.afterwards[0].did, Did::Done);
            assert!(matches!(again.kept, Ok(Some(_))), "{:?}", again.kept);
            let handed = open(weave).unwrap().handed_over;
            assert_eq!(handed[0].first, stage.commit("first-tip"));
            assert_eq!(handed[0].began, answered);
            aborts(weave);
            is_all_gone(weave, stage);
            assert_eq!(stage.commit("own"), stage.commit("first-tip"));
            assert_eq!(git(at, &["symbolic-ref", "--short", "HEAD"]), "own");
            let kept = git(
                at,
                &["for-each-ref", "--format=%(refname)", "refs/rwv/backup"],
            );
            let has =
                |of: &str| git_ends(at, &["merge-base", "--is-ancestor", answered.as_str(), of]);
            assert!(kept.lines().any(has), "{kept}");
        });
    }

    #[test]
    fn what_a_person_staged_elsewhere_neither_keeps_it_open_nor_is_unstaged() {
        each(&[Op::Rebase, Op::Merge], |weave, stage, op| {
            let at = &stage.at.0;
            written(weave, &hands_over(weave, stage, op));
            write(at, &[("stays", "staged\n")]);
            git(at, &["add", "stays"]);
            aborts(weave);
            assert_eq!(git(at, &["status", "--porcelain"]), "M  stays", "{op:?}");
            git(at, &["reset", "-q", "--hard"]);
            written(weave, &hands_over(weave, stage, op));
            git(
                at,
                &[if op == Op::Merge { "merge" } else { "rebase" }, "--abort"],
            );
            write(at, &[("stays", "staged\n")]);
            git(at, &["add", "stays"]);
            assert_eq!(stood(weave), Stood::AtFirst);
            assert!(ended_by_itself(weave));
        });
    }

    #[test]
    fn what_is_unresolved_keeps_it_open_wherever_it_is() {
        each(&[Op::Merge], |weave, stage, op| {
            let at = &stage.at.0;
            written(weave, &hands_over(weave, stage, op));
            git(at, &["merge", "--abort"]);
            assert!(ended_by_itself(weave));
            let id = git(at, &["rev-parse", "own:stays"]);
            let stages = [1, 2, 3]
                .map(|n| format!("100644 {id} {n}\tstays\n"))
                .concat();
            let file = weave.dir.join("stages");
            std::fs::write(&file, stages).unwrap();
            git(at, &["update-index", "--force-remove", "stays"]);
            let mut ran = crate::git::git_command_in_test();
            ran.args(["update-index", "--index-info"]).current_dir(at);
            ran.stdin(std::fs::File::open(&file).unwrap());
            assert!(ran.output().unwrap().status.success());
            assert_eq!(stood(weave), Stood::CutShort);
            assert!(!ended_by_itself(weave));
        });
    }

    #[test]
    fn what_a_person_staged_where_it_writes_keeps_it_open_and_is_kept_before_it_goes() {
        each(&[Op::Merge], |weave, stage, op| {
            let at = &stage.at.0;
            written(weave, &hands_over(weave, stage, op));
            git(at, &["merge", "--abort"]);
            write(at, &[("both", "a person's\n")]);
            git(at, &["add", "both"]);
            assert_eq!(stood(weave), Stood::CutShort);
            assert!(!ended_by_itself(weave));
            aborts(weave);
            assert_eq!(git(at, &["status", "--porcelain"]), "");
            let kept = git(
                at,
                &["for-each-ref", "--format=%(refname)", "refs/rwv/backup"],
            );
            let text = git(at, &["show", &format!("{kept}:both")]);
            assert_eq!(text, "a person's");
        });
    }

    /// Git takes such a file for what the index has.
    #[test]
    fn an_edit_that_git_is_told_not_to_look_at_is_kept_before_it_is_written_over() {
        each(&[Op::Rebase, Op::Merge], |weave, stage, op| {
            let at = &stage.at.0;
            written(weave, &hands_over(weave, stage, op));
            git(at, &["update-index", "--assume-unchanged", "comes"]);
            write(at, &[("comes", "hidden")]);
            aborts(weave);
            assert!(!at.join("comes").exists(), "{op:?}");
            let kept = git(
                at,
                &["for-each-ref", "--format=%(refname)", "refs/rwv/backup"],
            );
            let text = git(at, &["show", &format!("{kept}:comes")]);
            assert_eq!(text, "hidden", "{op:?}");
        });
    }

    fn kept(stage: &Stopped) -> String {
        let args = ["for-each-ref", "--format=%(refname)", "refs/rwv/backup"];
        git(&stage.at.0, &args)
    }

    #[test]
    fn a_text_that_git_ignores_is_held_by_the_restore_point_alone() {
        const SECRET: &str = "made-up-secret";
        each(&[Op::Rebase], |weave, stage, op| {
            let at = &stage.at.0;
            written(weave, &hands_over(weave, stage, op));
            git(at, &["rm", "-q", "--cached", "comes"]);
            let exclude = git(at, &["rev-parse", "--git-path", "info/exclude"]);
            let exclude = at.join(exclude);
            std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
            std::fs::write(exclude, "comes\n").unwrap();
            write(at, &[("comes", SECRET)]);
            aborts(weave);
            assert!(!at.join("comes").exists(), "{op:?}");
            let text = git(at, &["show", &format!("{}:comes", kept(stage))]);
            assert_eq!(text, SECRET, "{op:?}");
            git(at, &["update-ref", "-d", &kept(stage)]);
            git(at, &["gc", "-q", "--prune=now"]);
            assert!(!has_in_store(at, SECRET), "{op:?}");
        });
    }

    /// No undo brings a stop back. What it was kept by has to stay with that.
    #[test]
    fn an_undo_of_the_way_back_leaves_the_checkout_and_what_was_kept_of_it() {
        each(&[Op::Merge, Op::Rebase], |weave, stage, op| {
            let at = &stage.at.0;
            written(weave, &hands_over(weave, stage, op));
            stage.half_answered(op);
            // Then it comes back with the checkout, as a change of its own.
            let is_deleted = op == Op::Rebase;
            if is_deleted {
                git(at, &["update-ref", "-d", "refs/heads/own"]);
            }
            aborts(weave);
            let (stood, had) = (kept(stage), git(at, &["status", "--porcelain"]));
            assert!(!stood.is_empty());
            let writer = weave.writer();
            let last = writer.finished(&weave.store("a")).unwrap().swap_remove(0);
            let undo = writer.taking_back(&last.unwrap()).unwrap().unwrap();
            let left: Vec<_> = undo.left().iter().map(ToString::to_string).collect();
            let says = |why: &str| left.iter().any(|left| left.contains(why));
            assert!(says("what was stopped in it is gone"), "{left:?}");
            assert!(says("may hold what stood in"), "{left:?}");
            assert_eq!(says("which came with it, stays"), is_deleted, "{left:?}");
            writer.write(&undo, &weave.typed("undo")).this.unwrap();
            assert_eq!(kept(stage), stood);
            assert_eq!(git(at, &["status", "--porcelain"]), had);
            stage.is_as_before_the_start(weave, op, "undone");
            aborts(weave);
            is_all_gone(weave, stage);
        });
    }

    #[test]
    fn a_path_that_git_is_told_to_skip_is_named_and_nothing_goes_back_over_it() {
        each(&[Op::Rebase, Op::Merge], |weave, stage, op| {
            let at = &stage.at.0;
            written(weave, &hands_over(weave, stage, op));
            git(at, &["update-index", "--skip-worktree", "comes"]);
            write(at, &[("comes", "hidden")]);
            let Planned::Refused(why) = stage.asks(weave, op).unwrap().0 else {
                panic!("it leads back over it");
            };
            assert!(
                why.contains("comes: git is told that it's left out here"),
                "{why}"
            );
            git(at, &["update-index", "--no-skip-worktree", "comes"]);
            aborts(weave);
            is_all_gone(weave, stage);
        });
    }

    #[test]
    fn what_the_rules_leave_out_goes_back_in_the_index_alone() {
        for conflict_too in [false, true] {
            each(&Op::ALL, |weave, stage, op| {
                let at = &stage.at.0;
                let mut rules = vec!["/*", "!/comes", "!/goes", "!/first"];
                if conflict_too {
                    rules.push("!/both");
                }
                let set = ["sparse-checkout", "set", "--no-cone"];
                git(at, &[&set[..], &rules].concat());
                let state = || {
                    let mut files = crate::writer::on_disk::sample::below(at);
                    files.retain(|file| file.strip_prefix(at.join(".git")).is_err());
                    (files, git(at, &["ls-files", "-s", "-v"]))
                };
                let before = state();
                assert!(before.1.contains("S 100644"));
                written(weave, &hands_over(weave, stage, op));
                assert_ne!(state(), before, "{op:?}");
                aborts(weave);
                assert_eq!(state(), before, "{op:?}, {conflict_too}");
                is_all_gone(weave, stage);
            });
        }
    }

    #[test]
    fn answers_are_noted_where_a_person_has_git_do_so_before_a_branch_goes_back() {
        each(&Op::ALL, |weave, stage, op| {
            let at = &stage.at.0;
            for is_on in [false, true] {
                if is_on {
                    git(at, &["config", "rerere.enabled", "true"]);
                }
                written(weave, &hands_over(weave, stage, op));
                write(at, &[("both", "answer\n")]);
                aborts(weave);
                let git_dir = git(at, &["rev-parse", "--absolute-git-dir"]);
                assert!(!Path::new(&git_dir).join("MERGE_RR").exists(), "{op:?}");
                assert_eq!(git(at, &["status", "--porcelain"]), "");
                written(weave, &hands_over(weave, stage, op));
                let both = std::fs::read_to_string(at.join("both")).unwrap();
                assert_eq!(both == "answer\n", is_on, "{op:?}: {both}");
                aborts(weave);
            }
        });
    }

    #[test]
    fn a_checkout_on_another_branch_by_now_is_left_and_so_is_its_branch() {
        each(&[Op::Merge], |weave, stage, op| {
            let at = &stage.at.0;
            written(weave, &hands_over(weave, stage, op));
            write(at, &[("both", "answer\n")]);
            git(at, &["commit", "-q", "-am", "answered"]);
            let answered = stage.commit("own");
            git(at, &["switch", "-q", "-c", "other"]);
            write(at, &[("both", "more\n")]);
            let (planned, back) = stage.asks(weave, op).unwrap();
            assert_eq!(back, Back::Left);
            let Planned::Plan(plan) = planned else {
                panic!("{planned:?}");
            };
            assert_eq!(plan.changes(), []);
            assert!(plan.left()[0].why.contains("other"), "{:?}", plan.left());
            assert_eq!(stage.commit("own"), answered);
        });
    }

    /// A person may have told git to take such branches along.
    #[test]
    fn a_branch_that_was_not_handed_over_stays_where_it_is_on_the_way_there_and_back() {
        each(&[Op::Rebase], |weave, stage, op| {
            let at = &stage.at.0;
            git(at, &["config", "rebase.updateRefs", "true"]);
            git(at, &["branch", "-q", "between", "first-tip~2"]);
            let stood_at = stage.commit("between");
            written(weave, &hands_over(weave, stage, op));
            write(at, &[("both", "answer\n")]);
            git(at, &["add", "both"]);
            git(at, &["-c", "core.editor=true", "rebase", "--continue"]);
            assert_eq!(stood(weave), Stood::MovedOn);
            assert_eq!(stage.commit("between"), stood_at);
            aborts(weave);
            assert_eq!(stage.commit("between"), stood_at);
        });
    }

    #[test]
    fn a_branch_deleted_at_the_stop_is_there_again_after_it() {
        each(&[Op::Rebase], |weave, stage, op| {
            let at = &stage.at.0;
            written(weave, &hands_over(weave, stage, op));
            git(at, &["update-ref", "-d", "refs/heads/own"]);
            aborts(weave);
            is_all_gone(weave, stage);
            assert_eq!(stage.commit("own"), stage.commit("first-tip"));
            assert_eq!(git(at, &["symbolic-ref", "--short", "HEAD"]), "own");
            assert_eq!(git(at, &["status", "--porcelain"]), "");
        });
    }

    #[test]
    fn what_a_person_stopped_that_rwv_starts_none_of_is_left_for_them_to_end() {
        each(&[Op::Merge], |weave, stage, op| {
            let at = &stage.at.0;
            assert!(!git_ends(
                at,
                &["revert", "--no-edit", "first-tip~1", "target~1"]
            ));
            let (planned, back) = stage.asks(weave, op).unwrap();
            assert_eq!(back, Back::Left);
            let Planned::Plan(plan) = planned else {
                panic!("{planned:?}");
            };
            assert!(plan.left()[0].why.contains("revert"), "{:?}", plan.left());
        });
    }

    #[test]
    fn a_branch_with_something_in_the_way_is_left_and_nothing_is_noted_of_it() {
        each(&[Op::Rebase, Op::Merge], |weave, stage, op| {
            let at = &stage.at.0;
            let why = || {
                let plan = hands_over(weave, stage, op);
                assert_eq!((plan.changes(), plan.afterwards()), (&[][..], &[][..]));
                plan.left()[0].why.clone()
            };
            write(at, &[("comes", "a person's\n")]);
            assert!(why().contains("comes not tracked"), "{}", why());
            std::fs::remove_file(at.join("comes")).unwrap();
            write(at, &[("both", "edited\n")]);
            assert!(why().contains("both edited"), "{}", why());
            git(at, &["add", "both"]);
            assert!(
                why().contains("both marked for the next commit"),
                "{}",
                why()
            );
            git(at, &["reset", "-q", "--hard"]);
            write(at, &[("stays", "edited\n")]);
            match op {
                Op::Rebase => assert!(why().contains("stays edited"), "{}", why()),
                _ => assert_eq!(hands_over(weave, stage, op).left(), []),
            }
            git(at, &["reset", "-q", "--hard"]);
            stage.stops(op);
            assert!(why().contains("stopped in it") || why().contains("isn't on own"));
        });
    }

    #[test]
    fn nothing_begins_where_the_checkout_has_moved_since_it_was_noted() {
        for moved in [
            &["switch", "-q", "-c", "other"][..],
            &["commit", "-q", "--allow-empty", "-m", "more"],
        ] {
            each(&[Op::Merge], |weave, stage, op| {
                let plan = hands_over(weave, stage, op);
                let moves = |what: &str| {
                    if what == "say that it goes on" {
                        git(&stage.at.0, moved);
                    }
                };
                let watch = Before(moves);
                let ended = weave
                    .watched(&watch)
                    .write(&plan, &weave.typed("sync"))
                    .this;
                let did = ended.unwrap().unwrap().afterwards;
                assert!(
                    matches!(&did[0].did, Did::Not(why) if why.contains("isn't on own at")),
                    "{moved:?}: {did:?}"
                );
                assert_eq!(stage.stop(weave), None);
            });
        }
    }

    #[test]
    fn another_operation_is_not_written_over() {
        each(&[Op::Merge], |weave, stage, op| {
            written(weave, &hands_over(weave, stage, op));
            let operation = open(weave).unwrap();
            let other = Operation::new(
                root(weave),
                OpVerb::Pull,
                Vec::new(),
                operation.target.clone(),
            );
            let writer = weave.writer();
            let asked = planned(&writer.snapshot(), &|asking, mut draft: Draft<CommitId>| {
                let start = vec![stage.start(op)];
                let why = draft.hands_over(asking, &other, start)?.unwrap_err();
                Ok(Planned::Refused(why))
            });
            let Planned::Refused(why) = asked.unwrap() else {
                panic!("no refusal");
            };
            assert!(why.contains("sync --continue"), "{why}");
        });
    }
}
