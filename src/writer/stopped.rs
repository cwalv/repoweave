//! What the VCS has stopped in a checkout that is led back, taken away last of all in
//! the entry: left standing, a person's `git rebase --abort` would take what they
//! commit from here on off the branch without a word. Once it's gone the run can only
//! go on. The index tells who took it: this run does so only after it has changed that.

use super::checkouts::OfIndex;
use super::{Became, Run, Stands};
use crate::plan::OfCheckout;
use crate::vcs::{Looks, Stop};
use crate::whose::change::CheckoutAt;

#[derive(Debug, Clone)]
pub(super) struct OfStop {
    pub(super) at: CheckoutAt,
    pub(super) stop: Stop,
    pub(super) index: OfIndex,
}

impl OfStop {
    pub(super) fn said(&self) -> (String, String) {
        let from = format!("a stopped {}", self.stop.name());
        (from, "nothing stopped".to_owned())
    }
}

impl Run<'_, '_> {
    /// Have git keep what a person answered before any of it is looked at: git may
    /// write in the files itself.
    pub(super) fn note_answers(&self, led: &[OfCheckout]) {
        for it in led.iter().filter(|it| it.ends.is_some()) {
            let files = self.writer.files;
            let noted = self.effects.make("have git note the answers", |by| {
                files.note_answers(by, &it.at)
            });
            if let Err(e) = noted {
                eprintln!("{}: git couldn't note how it was answered: {e:#}", it.at);
            }
        }
    }

    pub(super) fn stop_stands(&self, it: &OfStop, id: &str) -> Result<Stands, String> {
        let midst = self.writer.files.midst(&it.at, &Looks::AT_NONE);
        let stop = midst.map_err(|e| format!("{e:#}"))?.stop;
        let is_ours = || {
            let index = self.index_stands(&it.index, id);
            index.map(|index| matches!(index, Stands::To { ours: true } | Stands::Beyond))
        };
        Ok(match stop {
            None => Stands::To { ours: is_ours()? },
            Some(stop) if stop == it.stop => Stands::From,
            Some(stop) if stop.is_of(&it.stop) && is_ours()? => Stands::Between,
            Some(stop) => Stands::Theirs(format!("another {} is stopped in it now", stop.name())),
        })
    }

    pub(super) fn end_stops(
        &self,
        stops: &[(usize, OfStop)],
        told: &mut [Became],
    ) -> Result<(), String> {
        for (n, it) in stops {
            for part in it.stop.forget() {
                let files = self.writer.files;
                self.effects
                    .make("take away what is stopped", |by| {
                        files.forget(by, &it.at, *part)
                    })
                    .map_err(|e| format!("{}: {e:#}", it.at))?;
            }
            told[*n] = Became::Written;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::plan::back::Back;
    use crate::plan::operation::tests::operation;
    use crate::plan::operation::HandedOver;
    use crate::plan::{Draft, HeadAt, Plan, Planned};
    use crate::vcs::{CommitId, Looks, RawRefName, Start, Stop, Work, WriteBit};
    use crate::whose::change::{BranchAt, CheckoutAt, StoreAt};
    use crate::writer::on_disk::sample::{git, Weave};
    use crate::writer::NotWritten;
    use std::cell::Cell;
    use std::path::Path;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Op {
        Rebase,
        Merge,
        Pick,
        /// Of three commits, which stops at the second.
        Picks,
    }

    impl Op {
        pub(crate) const ALL: [Self; 4] = [Self::Rebase, Self::Merge, Self::Pick, Self::Picks];

        fn args(self) -> &'static [&'static str] {
            match self {
                Self::Rebase => &[
                    "rebase",
                    "--merge",
                    "--no-update-refs",
                    "--no-autostash",
                    "--onto",
                    "target",
                    "base",
                ],
                Self::Merge => &["merge", "--no-ff", "--no-edit", "--no-autostash", "target"],
                Self::Pick => &["cherry-pick", "-x", "target~1"],
                Self::Picks => &["cherry-pick", "-x", "base..target"],
            }
        }
    }

    pub(crate) fn write(at: &Path, files: &[(&str, &str)]) {
        for (path, text) in files {
            std::fs::write(at.join(path), text).unwrap();
        }
    }

    /// Whether it did, which a stop isn't.
    pub(crate) fn git_ends(at: &Path, args: &[&str]) -> bool {
        let mut git = crate::git::git_command_in_test();
        git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
        let out = git.args(args).current_dir(at).output().unwrap();
        out.status.success()
    }

    /// A clone's own checkout, or one linked to a clone, on "own", which has "both"
    /// otherwise than "target" does. No text ends in a line's end, for a sample's side is
    /// told without.
    #[derive(Debug, Clone)]
    pub(crate) struct Stopped {
        pub(crate) at: CheckoutAt,
        store: StoreAt,
    }

    impl Stopped {
        pub(crate) fn of(weave: &Weave, is_linked: bool) -> Self {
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

        fn commits(&self, message: &str, files: &[(&str, &str)]) {
            let at = &self.at.0;
            write(at, files);
            git(at, &["add", "-A"]);
            git(at, &["commit", "-q", "-m", message]);
        }

        pub(crate) fn branches(&self) {
            let at = &self.at.0;
            git(at, &["switch", "-q", "--orphan", "base"]);
            let base = [("both", "1"), ("goes", "goes"), ("stays", "stays")];
            self.commits("base", &base);
            git(at, &["switch", "-q", "-c", "own"]);
            self.commits("first", &[("first", "first")]);
            self.commits("second", &[("both", "own"), ("second", "second")]);
            self.commits("third", &[("third", "third")]);
            git(at, &["switch", "-q", "-c", "target", "base"]);
            self.commits("before", &[("before", "before")]);
            git(at, &["rm", "-q", "goes"]);
            self.commits("conflicts", &[("both", "target"), ("comes", "comes")]);
            self.commits("after", &[("after", "after")]);
            git(at, &["switch", "-q", "own"]);
            git(at, &["branch", "-q", "first-tip"]);
            git(at, &["pack-refs", "--all"]);
        }

        pub(crate) fn set(&self, op: Op) {
            self.branches();
            self.stops(op);
        }

        pub(crate) fn stops(&self, op: Op) {
            assert!(!git_ends(&self.at.0, op.args()), "{op:?} didn't stop");
        }

        /// What a person does at the stop, there and beside it.
        pub(crate) fn half_answered(&self, op: Op) {
            let at = &self.at.0;
            write(at, &[("both", "half"), ("stays", "edited")]);
            write(at, &[("theirs", "untracked")]);
            let taken_in = match op {
                Op::Rebase => "second",
                _ => "comes",
            };
            write(at, &[(taken_in, "edited")]);
        }

        pub(crate) fn commit(&self, name: &str) -> CommitId {
            CommitId::parse(&git(&self.at.0, &["rev-parse", name])).unwrap()
        }

        pub(crate) fn branch(&self, name: &str) -> BranchAt {
            BranchAt {
                store: self.store.clone(),
                branch: RawRefName::new(name),
            }
        }

        pub(crate) fn target(&self, op: Op) -> CommitId {
            self.commit(match op {
                Op::Pick => "target~1",
                Op::Rebase | Op::Merge | Op::Picks => "target",
            })
        }

        pub(crate) fn handed_over(&self, weave: &Weave) -> HandedOver {
            HandedOver {
                repo: self.at.0.strip_prefix(&weave.dir).unwrap().to_owned(),
                branch: RawRefName::new("own"),
                first: self.commit("first-tip"),
                began: self.commit("first-tip"),
            }
        }

        pub(crate) fn start(&self, op: Op) -> Start {
            let commit = |of: &str| self.commit(of);
            Start {
                at: self.at.clone(),
                store: self.store.clone(),
                branch: RawRefName::new("own"),
                from: commit("own"),
                does: match op {
                    Op::Rebase => Work::Rebase {
                        onto: commit("target"),
                        base: commit("base"),
                    },
                    Op::Merge => Work::Merge {
                        with: commit("target"),
                        message: "both".to_owned(),
                    },
                    Op::Pick => Work::Pick {
                        commits: vec![commit("target~1")],
                    },
                    Op::Picks => Work::Pick {
                        commits: ["target~2", "target~1", "target"].map(commit).into(),
                    },
                },
            }
        }

        pub(crate) fn asks(&self, weave: &Weave, op: Op) -> Result<(Planned<Plan>, Back), String> {
            let back = Cell::new(None);
            let writer = weave.writer();
            let planned = crate::plan::planned(&writer.snapshot(), &|asking, mut draft| {
                let keeps = crate::git::kept_texts();
                let operation = operation(weave, self.target(op));
                let led = draft.takes_back(asking, keeps, &operation, &self.handed_over(weave))?;
                back.set(Some(led));
                Ok(Planned::Plan(draft))
            });
            let planned = planned.map_err(|unread| format!("{unread:?}"))?;
            Ok((planned, back.get().unwrap()))
        }

        pub(crate) fn led_back(&self, weave: &Weave, op: Op) -> (Plan, Back) {
            match self.asks(weave, op).unwrap() {
                (Planned::Plan(plan), back) => (plan, back),
                (other, _) => panic!("{other:?}"),
            }
        }

        pub(crate) fn stop(&self, weave: &Weave) -> Option<Stop> {
            let files = weave.writer().files;
            files.midst(&self.at, &Looks::AT_NONE).unwrap().stop
        }

        /// But for what the person has beside it.
        pub(crate) fn is_as_before_the_start(&self, weave: &Weave, op: Op, of: &str) {
            let at = &self.at.0;
            assert_eq!(self.stop(weave), None, "{of}");
            let on = git(at, &["symbolic-ref", "--short", "HEAD"]);
            assert_eq!(on, "own", "{of}");
            assert_eq!(self.commit("own"), self.commit("first-tip"), "{of}");
            let status = git(at, &["status", "--porcelain"]);
            assert_eq!(status, "M stays\n?? theirs", "{of}");
            let own = git(at, &["rev-parse", "--absolute-git-dir"]);
            for left in [
                "MERGE_MSG",
                "MERGE_MODE",
                "MERGE_RR",
                "MERGE_HEAD",
                "sequencer",
            ] {
                assert!(!Path::new(&own).join(left).exists(), "{of}: {left}");
            }
            for left in ["REBASE_HEAD", "CHERRY_PICK_HEAD", "AUTO_MERGE"] {
                assert!(
                    !git_ends(at, &["rev-parse", "-q", "--verify", left]),
                    "{of}: {left}"
                );
            }
            let aborts = match op {
                Op::Rebase => "rebase",
                Op::Merge => "merge",
                Op::Pick | Op::Picks => "cherry-pick",
            };
            assert!(!git_ends(at, &[aborts, "--abort"]), "{of}");
        }

        #[cfg(unix)]
        pub(crate) fn goes_and_comes(&self, weave: &Weave, _: Op) -> Result<(), NotWritten> {
            for to in ["base", "first-tip"] {
                let to = self.commit(to);
                let plan = weave.plan(|draft: &mut Draft<CommitId>| {
                    let on = HeadAt::Branch(self.branch("own"));
                    draft.brings(self.at.clone(), on, to.clone(), WriteBit::Writable, &[]);
                });
                weave.writer().write(&plan, &weave.typed("other")).this?;
            }
            Ok(())
        }
    }
}
