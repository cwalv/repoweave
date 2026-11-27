//! A lease-holding verb's housekeeping: a checkout whose record of its moves
//! was cleared, and which holds no tracked edit, is recorded as standing at
//! its tip before the verb goes on. Meanwhile the operator may edit a file,
//! leave one the VCS does not compare, or move the checkout's branch from
//! another checkout; rwv may be killed at any step.
//!
//! The record claims the files are the tip's. It is written only where that
//! holds at the moment of the write: the tip the verb read is still the
//! tip, and no edit stands, a file the VCS does not compare included. A
//! record that cannot be written leaves the checkout as it was and the verb
//! goes on.

use crate::explore::{Budget, Model, Violation};

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    /// The record is written without comparing the tip with the one read.
    pub no_compare: bool,
    /// A file the VCS does not compare is not counted as an edit.
    pub records_not_compared: bool,
    /// A record that cannot be written fails the verb.
    pub fails_the_verb: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub moves: u8,
    pub kills: u8,
    pub mutants: Mutants,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Files {
    Tip,
    Edited,
    NotCompared,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Pc {
    Read,
    Record { tip: u8 },
    Went,
    Failed,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    /// The branch's tip, and the commit the files were last brought to.
    tip: u8,
    files_at: u8,
    files: Files,
    recorded: bool,
    verb: Option<Pc>,
    moves: u8,
    kills: u8,
    wrong: Option<&'static str>,
}

fn edited(cfg: &Cfg, files: Files) -> bool {
    match files {
        Files::Tip => false,
        Files::Edited => true,
        Files::NotCompared => !cfg.mutants.records_not_compared,
    }
}

fn verb_step(cfg: &Cfg, s: &mut S) -> String {
    match s.verb.expect("a live verb") {
        Pc::Read => {
            if s.recorded || s.files_at != s.tip || edited(cfg, s.files) {
                s.verb = Some(Pc::Went);
                return "read: nothing to record".into();
            }
            s.verb = Some(Pc::Record { tip: s.tip });
            "read: a clean checkout with no record".into()
        }
        Pc::Record { tip } => {
            let holds = (cfg.mutants.no_compare || s.tip == tip) && !edited(cfg, s.files);
            if holds {
                if s.files_at != s.tip || s.files != Files::Tip {
                    s.wrong = Some("a record says the files are the tip's while they are not");
                }
                s.recorded = true;
                s.files_at = s.tip;
                s.verb = Some(Pc::Went);
                return "recorded".into();
            }
            s.verb = Some(match cfg.mutants.fails_the_verb {
                true => Pc::Failed,
                false => Pc::Went,
            });
            "the record cannot be written: the checkout is left as it is".into()
        }
        Pc::Went | Pc::Failed => unreachable!("an ended verb takes no step"),
    }
}

pub struct HousekeepModel {
    pub cfg: Cfg,
}

impl Model for HousekeepModel {
    type State = S;

    fn initial(&self) -> Vec<(S, String)> {
        vec![(
            S {
                tip: 0,
                files_at: 0,
                files: Files::Tip,
                recorded: false,
                verb: Some(Pc::Read),
                moves: 0,
                kills: 0,
                wrong: None,
            },
            "a clean checkout whose record of its moves was cleared".into(),
        )]
    }

    fn successors(&self, s: &S) -> Vec<(S, String)> {
        let mut out = Vec::new();
        if matches!(s.verb, Some(Pc::Read | Pc::Record { .. })) {
            let mut t = s.clone();
            let l = verb_step(&self.cfg, &mut t);
            out.push((t, l));
            let mut k = s.clone();
            k.verb = None;
            k.kills += 1;
            out.push((k, "KILL rwv".into()));
        }
        if s.files == Files::Tip {
            for (files, l) in [
                (Files::Edited, "operator edits a file"),
                (
                    Files::NotCompared,
                    "operator marks a file the VCS does not compare",
                ),
            ] {
                let mut t = s.clone();
                t.files = files;
                out.push((t, l.into()));
            }
        }
        if s.tip < 2 {
            let mut t = s.clone();
            t.tip += 1;
            t.moves += 1;
            out.push((t, "the branch moves from another checkout".into()));
        }
        out
    }

    fn check(&self, t: &S, _: &str) -> Vec<Violation> {
        let mut v = Vec::new();
        if let Some(w) = t.wrong {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: w.into(),
                recovery: None,
            });
        }
        if t.verb == Some(Pc::Failed) {
            v.push(Violation {
                kind: "VERB-FAILED",
                key: "a record that could not be written failed the verb".into(),
                recovery: None,
            });
        }
        v
    }

    fn terminal(&self, _: &str) -> bool {
        true
    }

    fn recovery(&self, _: &S) -> Option<Result<usize, Violation>> {
        None
    }

    fn pruned(&self, t: &S) -> bool {
        t.kills > self.cfg.kills || t.moves > self.cfg.moves
    }

    fn show(&self, s: &S) -> String {
        format!(
            "tip {} files at {} {:?} recorded {} verb {:?}",
            s.tip, s.files_at, s.files, s.recorded, s.verb
        )
    }

    fn budget(&self, s: &S) -> Budget {
        [
            self.cfg.kills.saturating_sub(s.kills),
            self.cfg.moves.saturating_sub(s.moves),
            0,
            0,
            0,
            0,
            0,
            0,
        ]
    }

    fn set_budget(&self, s: &mut S, b: Budget) {
        s.kills = self.cfg.kills - b[0];
        s.moves = self.cfg.moves - b[1];
    }
}
