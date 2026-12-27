//! `rwv workweave delete`, and the same steps run by a landing that retires
//! its seat. A run empties the trash an earlier one left, then asks of all
//! that would go, the feature's branch included, and writes nothing until
//! every answer is in. What holds the workweave ends the run there: a delete
//! refuses, a landing is over and leaves the workweave, whose end is the
//! delete's from then on. Where nothing does, it writes a journal naming the
//! feature and its target into the workweave's directory, removes the
//! checkouts, the project's last, moves every entry but the marker and the
//! journal into a trash slot (a retiring landing's op record with them, which
//! ends that operation), takes the feature's branch where it was landed as
//! asked and still is, then its branch record, removes the directory, and
//! forgets the index entry. rwv is killed between any two steps.
//!
//! A rerun reads the feature from the journal once the project checkout is
//! gone. While that checkout stands an op record is the landing's, which
//! `rwv land --continue` goes on with and a delete refuses; without it the
//! landing has nothing to go on from, and `rwv workweave delete` finishes, as
//! `rwv doctor --fix` does where no op record stands either.
//!
//! While a checkout stands the operator commits on the feature, unlanded, and
//! may land it. A commit made after the asking stops the removal of its
//! checkout in rwv; here the run goes on, which is harder on the rule. What
//! nobody gave a word for comes to stand in the workweave between runs only:
//! what is saved there while a run removes it is not in this model, nor that a
//! checkout's edits are kept in a restore point directly before it goes, which
//! `linked.rs` holds.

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
    /// The journal is written before everything is asked.
    pub journal_first: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub shape: Shape,
    pub kills: u8,
    pub edits: u8,
    /// How often something comes to stand there that holds the workweave.
    pub puts: u8,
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
    /// The feature this run knows, and its branch as asked about.
    feature: bool,
    opened: Option<Branch>,
    proc: Option<Pc>,
    /// The run is `rwv land --continue`.
    continuing: bool,
    /// Something stands in the workweave that nobody gave a word for.
    held: bool,
    /// The branch stayed, and the operator was told.
    named: bool,
    lost: bool,
    /// A run that took nothing left its journal.
    trace: bool,
    edits_left: u8,
    puts_left: u8,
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
            s.slot = false;
            if s.op_record && s.checkouts != s.continuing {
                s.proc = None;
                return match s.continuing {
                    true => "no project checkout to go on from: fails".into(),
                    false => "an operation's record stands: refused, naming its verb".into(),
                };
            }
            if !s.dir {
                s.proc = Some(Pc::Forget);
                return "the directory is gone: forget its entry".into();
            }
            let had_journal = s.journal;
            s.journal |= cfg.mutants.journal_first;
            if s.held {
                s.proc = None;
                s.trace = s.journal && !had_journal;
                if s.continuing {
                    s.op_record = false;
                    return "held: the landing is over and leaves the workweave".into();
                }
                return "held: refused".into();
            }
            s.feature = (s.checkouts || s.journal) && s.branch.is_some();
            s.opened = if s.feature { s.branch } else { None };
            s.proc = Some(after_journal(cfg));
            if s.feature {
                "asked; nothing holds it, and the feature is known".into()
            } else {
                "asked; no branch of the feature is known to stand".into()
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
            let was_landed = s.opened.is_some_and(|o| o.landed);
            if !was_landed || !b.landed && !cfg.mutants.rule_unchecked {
                s.named = true;
                return "the feature was not landed when asked, or is no more: left, named".into();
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

/// A landed feature's branch outlives the workweave unsaid, or a checkout
/// stands with no workweave to find it by.
fn unfinished(s: &S) -> bool {
    let is_owed = s.branch.is_some_and(|b| b.landed) && !s.named;
    s.indexed || s.dir || s.checkouts || s.slot || s.op_record || is_owed
}

pub struct WorkweaveDeleteModel {
    pub cfg: Cfg,
}

impl Model for WorkweaveDeleteModel {
    type State = S;

    fn initial(&self) -> Vec<(S, String)> {
        let retiring = self.cfg.shape == Shape::RetiringLanding;
        let free = S {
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
            held: false,
            named: false,
            lost: false,
            trace: false,
            edits_left: self.cfg.edits,
            puts_left: self.cfg.puts,
            kills: 0,
        };
        let shape = self.cfg.shape;
        let mut out = vec![(free.clone(), format!("{shape:?}: the feature landed"))];
        if self.cfg.puts > 0 {
            let held = S {
                held: true,
                puts_left: self.cfg.puts - 1,
                ..free
            };
            out.push((
                held,
                format!("{shape:?}: the feature landed, and something holds the workweave"),
            ));
        }
        out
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
        if s.proc.is_none() && s.dir {
            if s.held {
                let mut t = s.clone();
                t.held = false;
                out.push((
                    t,
                    "operator moves away what holds it, or gives the word".into(),
                ));
            } else if s.puts_left > 0 {
                let mut t = s.clone();
                t.held = true;
                t.puts_left -= 1;
                out.push((t, "something comes to stand in the workweave".into()));
            }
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
        if t.trace {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: "a run that took nothing left its journal".into(),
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
                s.held = false;
                s.proc = Some(Pc::Judge);
                s.continuing = s.op_record && s.checkouts;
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
            "indexed {} dir {} journal {} checkouts {} op_record {} held {} branch {:?} record {} proc {:?}",
            s.indexed, s.dir, s.journal, s.checkouts, s.op_record, s.held, s.branch, s.branch_record, s.proc
        )
    }

    fn budget(&self, s: &S) -> Budget {
        [
            self.cfg.kills.saturating_sub(s.kills),
            s.edits_left,
            s.puts_left,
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
        s.puts_left = b[2];
    }
}
