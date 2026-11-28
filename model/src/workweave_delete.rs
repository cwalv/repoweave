//! `rwv workweave delete`, and the same steps run by a landing that retires
//! its seat. It judges the workweave and opens the deletion rule for its
//! feature branch onto the target, writes a journal naming both into the
//! workweave's directory, removes the checkouts, moves every entry but the
//! marker and the journal into a trash slot (a retiring landing's op record
//! with them, which ends that operation), applies the rule (the feature
//! branch deleted where the target holds all of it, then its branch record
//! dropped), removes the directory, and forgets the index entry. rwv is
//! killed between any two steps. A rerun of `rwv workweave delete`, or
//! `rwv doctor --fix`, finishes a workweave whose project checkout is gone
//! and that holds no op record, reading the feature from the journal; one
//! whose op record stands is the landing's, and `rwv land --continue`
//! finishes it. While a checkout stands the operator commits on the
//! feature, unlanded.

use crate::explore::{Budget, Model, Violation};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    Delete,
    RetiringLanding,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    /// The journal is written after the checkouts are removed.
    pub journal_late: bool,
    /// The rule deletes the branch on the judgment opened at the start, not
    /// on what the branch holds when it is applied.
    pub rule_unchecked: bool,
    /// The index entry is forgotten before the directory goes.
    pub forget_first: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub shape: Shape,
    pub kills: u8,
    pub edits: u8,
    pub mutants: Mutants,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Pc {
    Judge,
    Journal,
    Checkouts,
    Trash,
    DropSlot,
    BranchDelete,
    RecordDrop,
    RemoveDir,
    Forget,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Branch {
    /// The target holds every commit of it.
    landed: bool,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    indexed: bool,
    /// The directory, with its marker.
    dir: bool,
    journal: bool,
    checkouts: bool,
    /// The directory's other entries.
    entries: bool,
    op_record: bool,
    slot: bool,
    branch: Option<Branch>,
    branch_record: bool,
    /// The feature this run knows, and the rule opened on it.
    feature: bool,
    opened: Option<Branch>,
    proc: Option<Pc>,
    /// The run is `rwv land --continue`.
    continuing: bool,
    lost: bool,
    edits_left: u8,
    kills: u8,
}

fn after_journal(cfg: &Cfg) -> Pc {
    if cfg.mutants.journal_late {
        Pc::Checkouts
    } else {
        Pc::Journal
    }
}

fn step(cfg: &Cfg, s: &mut S) -> String {
    let pc = s.proc.expect("a live run");
    match pc {
        Pc::Judge => {
            if !s.indexed {
                s.proc = None;
                return "no workweave by that name: refused".into();
            }
            if s.op_record && !s.continuing {
                s.proc = None;
                return "an operation's record stands: refused, naming rwv land --continue".into();
            }
            if !s.dir {
                s.proc = Some(Pc::Forget);
                return "the directory is gone: forget its entry".into();
            }
            s.feature = s.checkouts || s.journal;
            s.opened = if s.feature { s.branch } else { None };
            s.proc = Some(after_journal(cfg));
            if s.feature {
                "judged; the deletion rule opened on the feature".into()
            } else {
                "judged; no checkout or journal names the feature: the rule is skipped".into()
            }
        }
        Pc::Journal => {
            if s.feature {
                s.journal = true;
            }
            s.proc = Some(if cfg.mutants.journal_late {
                Pc::Trash
            } else {
                Pc::Checkouts
            });
            ".rwv-deleting written".into()
        }
        Pc::Checkouts => {
            s.checkouts = false;
            s.proc = Some(if cfg.mutants.journal_late {
                Pc::Journal
            } else {
                Pc::Trash
            });
            "the checkouts and the project worktree removed".into()
        }
        Pc::Trash => {
            if s.entries || s.op_record {
                s.slot = true;
            }
            s.entries = false;
            s.op_record = false;
            s.proc = Some(Pc::DropSlot);
            "every entry but the marker and journal moved into the trash".into()
        }
        Pc::DropSlot => {
            s.slot = false;
            s.proc = Some(Pc::BranchDelete);
            "the trash slot deleted".into()
        }
        Pc::BranchDelete => {
            s.proc = Some(Pc::RecordDrop);
            let Some(b) = s.branch.filter(|_| s.feature) else {
                return "no feature branch: the rule skipped".into();
            };
            let landed = if cfg.mutants.rule_unchecked {
                s.opened.is_some_and(|o| o.landed)
            } else {
                b.landed
            };
            if !landed {
                return "the feature holds work the target lacks: kept and listed".into();
            }
            if !b.landed {
                s.lost = true;
            }
            s.branch = None;
            "the feature branch deleted".into()
        }
        Pc::RecordDrop => {
            if s.feature && s.branch.is_none() {
                s.branch_record = false;
            }
            s.proc = Some(if cfg.mutants.forget_first {
                Pc::Forget
            } else {
                Pc::RemoveDir
            });
            "the branch record dropped".into()
        }
        Pc::RemoveDir => {
            s.dir = false;
            s.journal = false;
            s.op_record = false;
            s.proc = (!cfg.mutants.forget_first).then_some(Pc::Forget);
            "the directory removed".into()
        }
        Pc::Forget => {
            s.indexed = false;
            s.proc = (cfg.mutants.forget_first && s.dir).then_some(Pc::RemoveDir);
            "the index entry forgotten".into()
        }
    }
}

/// A landed feature's branch outlives the workweave, or a checkout stands
/// with no workweave to find it by.
fn unfinished(s: &S) -> bool {
    s.indexed || s.dir || s.checkouts || s.slot || s.op_record || s.branch.is_some_and(|b| b.landed)
}

pub struct WorkweaveDeleteModel {
    pub cfg: Cfg,
}

impl Model for WorkweaveDeleteModel {
    type State = S;

    fn initial(&self) -> Vec<(S, String)> {
        let retiring = self.cfg.shape == Shape::RetiringLanding;
        vec![(
            S {
                indexed: true,
                dir: true,
                journal: false,
                checkouts: true,
                entries: true,
                op_record: retiring,
                slot: false,
                branch: Some(Branch { landed: true }),
                branch_record: true,
                feature: false,
                opened: None,
                proc: Some(Pc::Judge),
                continuing: retiring,
                lost: false,
                edits_left: self.cfg.edits,
                kills: 0,
            },
            format!("{:?}: the feature landed", self.cfg.shape),
        )]
    }

    fn successors(&self, s: &S) -> Vec<(S, String)> {
        let mut out = Vec::new();
        match s.proc {
            Some(_) => {
                let mut t = s.clone();
                let l = step(&self.cfg, &mut t);
                out.push((t, l));
                let mut k = s.clone();
                k.proc = None;
                k.kills += 1;
                out.push((k, "KILL rwv".into()));
            }
            None if unfinished(s) && (s.indexed || s.dir) => {
                let mut t = s.clone();
                t.proc = Some(Pc::Judge);
                t.continuing = false;
                out.push((t, "operator runs rwv workweave delete".into()));
                if s.op_record {
                    let mut t = s.clone();
                    t.proc = Some(Pc::Judge);
                    t.continuing = true;
                    out.push((t, "operator runs rwv land --continue".into()));
                }
            }
            None => {}
        }
        let before_removal = !matches!(s.proc, Some(Pc::Checkouts));
        if s.edits_left > 0 && s.checkouts && before_removal {
            if let Some(b) = s.branch {
                let mut t = s.clone();
                t.branch = Some(Branch { landed: !b.landed });
                t.edits_left -= 1;
                out.push((
                    t,
                    if b.landed {
                        "operator commits on the feature, unlanded".into()
                    } else {
                        "the operator's commit lands on the target".into()
                    },
                ));
            }
        }
        out
    }

    fn check(&self, t: &S, label: &str) -> Vec<Violation> {
        let mut v = Vec::new();
        if t.lost {
            v.push(Violation {
                kind: "LOSS",
                key: label.into(),
                recovery: None,
            });
        }
        if t.proc.is_none() && !t.indexed && !t.dir && unfinished(t) {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: "the workweave is unfindable with its delete unfinished".into(),
                recovery: None,
            });
        }
        v
    }

    fn terminal(&self, kind: &str) -> bool {
        kind != "RECOVERY-FAILS"
    }

    fn recovery(&self, t: &S) -> Option<Result<usize, Violation>> {
        if t.proc.is_some() || t.lost || !(t.indexed || t.dir) {
            return None;
        }
        let mut s = t.clone();
        let mut n = 0;
        while unfinished(&s) {
            if n > 40 || s.lost || !(s.indexed || s.dir) && s.proc.is_none() {
                return Some(Err(Violation {
                    kind: "RECOVERY-FAILS",
                    key: "running the verb again does not finish the delete".into(),
                    recovery: None,
                }));
            }
            if s.proc.is_none() {
                s.proc = Some(Pc::Judge);
                s.continuing = s.op_record;
            }
            step(&self.cfg, &mut s);
            n += 1;
        }
        Some(Ok(n))
    }

    fn pruned(&self, t: &S) -> bool {
        t.kills > self.cfg.kills
    }

    fn show(&self, s: &S) -> String {
        format!(
            "indexed {} dir {} journal {} checkouts {} op_record {} branch {:?} record {} proc {:?}",
            s.indexed, s.dir, s.journal, s.checkouts, s.op_record, s.branch, s.branch_record, s.proc
        )
    }

    fn budget(&self, s: &S) -> Budget {
        [
            self.cfg.kills.saturating_sub(s.kills),
            s.edits_left,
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
        s.edits_left = b[1];
    }
}
