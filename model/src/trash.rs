//! A tree removed through the trash: `rwv member remove --delete` (the
//! manifest's removal committed, then the clone judged again and renamed
//! into a `.rwv-trash` slot beside it, then deleted) and `rwv workweave
//! delete` (its checkouts gone, every entry of the workweave's directory
//! but its marker moved into the trash and deleted, the directory removed
//! in place, then its index entry forgotten). No operation record:
//! a kill anywhere is finished by running the verb again, which deletes a
//! standing trash slot unjudged and judges afresh whatever still stands at
//! its path, or by `rwv doctor --fix`, which deletes abandoned trash. The
//! operator commits in a member's clone, and pushes, at any time before the
//! verb's last read of it. A workweave's directory holds no commits of its
//! own once its checkouts are gone (their removal is `linked.rs`'s and
//! `checkouts.rs`'s), so it is trashed without a second read.

use crate::explore::{Budget, Model, Violation};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    MemberRemove,
    WorkweaveDelete,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    /// The tree is renamed into the trash on the first judgment, not one
    /// read again just before.
    pub no_recheck: bool,
    /// A member's clone goes before the manifest's removal is committed.
    pub trash_before_commit: bool,
    /// A workweave's index entry is forgotten before its directory goes.
    pub forget_first: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub shape: Shape,
    pub kills: u8,
    pub edits: u8,
    pub mutants: Mutants,
}

/// The tree: whether it holds a commit no remote has, by the edit's id.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Tree {
    unpublished: Option<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Pc {
    Judge,
    Commit,
    Recheck,
    Trash,
    Delete,
    Forget,
    Done,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    /// The tree at its path.
    at_path: Option<Tree>,
    /// The tree in a trash slot.
    trashed: Option<Tree>,
    /// The weave names the tree: the committed manifest lists the member,
    /// or the index holds the workweave.
    named: bool,
    /// The tree as this run judged it.
    judged: Option<Tree>,
    proc: Option<Pc>,
    lost: bool,
    next_id: u8,
    edits_left: u8,
    kills: u8,
}

fn first(cfg: &Cfg) -> Pc {
    match cfg.shape {
        Shape::MemberRemove if cfg.mutants.trash_before_commit => Pc::Recheck,
        Shape::MemberRemove => Pc::Commit,
        Shape::WorkweaveDelete if cfg.mutants.forget_first => Pc::Forget,
        Shape::WorkweaveDelete => Pc::Recheck,
    }
}

fn after_delete(cfg: &Cfg) -> Pc {
    match cfg.shape {
        Shape::MemberRemove if cfg.mutants.trash_before_commit => Pc::Commit,
        Shape::WorkweaveDelete if !cfg.mutants.forget_first => Pc::Forget,
        _ => Pc::Done,
    }
}

fn step(cfg: &Cfg, s: &mut S) -> String {
    let pc = s.proc.expect("a live run");
    match pc {
        Pc::Judge => {
            if cfg.shape == Shape::WorkweaveDelete && !s.named {
                s.proc = None;
                return "no workweave by that name: refused".into();
            }
            if s.trashed.is_some() {
                s.trashed = None;
                return "a trash slot this verb left: deleted unjudged".into();
            }
            match s.at_path {
                Some(Tree {
                    unpublished: Some(_),
                }) => {
                    s.proc = None;
                    "the tree holds a commit no remote has: refused before anything moves".into()
                }
                Some(t) => {
                    s.judged = Some(t);
                    s.proc = Some(if s.named { first(cfg) } else { Pc::Recheck });
                    "judged".into()
                }
                None => {
                    s.proc = Some(if s.named { first(cfg) } else { Pc::Done });
                    "the tree is gone already".into()
                }
            }
        }
        Pc::Commit | Pc::Forget => {
            s.named = false;
            s.proc = Some(match pc {
                Pc::Commit if cfg.mutants.trash_before_commit => Pc::Done,
                Pc::Commit => Pc::Recheck,
                _ if cfg.mutants.forget_first => Pc::Recheck,
                _ => Pc::Done,
            });
            match cfg.shape {
                Shape::MemberRemove => "the manifest's removal committed".into(),
                Shape::WorkweaveDelete => "the index entry forgotten".into(),
            }
        }
        Pc::Recheck => {
            if s.at_path.is_none() {
                s.proc = Some(after_delete(cfg));
                return "nothing at the path to move".into();
            }
            if s.at_path != s.judged && !cfg.mutants.no_recheck {
                s.proc = None;
                return "the tree changed since it was judged: refused, nothing removed".into();
            }
            s.proc = Some(Pc::Trash);
            "read again: as judged".into()
        }
        Pc::Trash => {
            s.trashed = s.at_path.take();
            s.proc = Some(Pc::Delete);
            "the tree renamed into the trash".into()
        }
        Pc::Delete => {
            if s.trashed.is_some_and(|t| t.unpublished.is_some()) {
                s.lost = true;
            }
            s.trashed = None;
            s.proc = Some(after_delete(cfg));
            "the trash slot deleted".into()
        }
        Pc::Done => {
            s.proc = None;
            "done".into()
        }
    }
}

/// The project's committed manifest names a member whose clone is gone. A
/// workweave's index entry outliving its directory is not this: it is how a
/// rerun finds the workweave to finish deleting it.
fn names_missing(cfg: &Cfg, s: &S) -> bool {
    cfg.shape == Shape::MemberRemove && s.proc.is_none() && s.named && s.at_path.is_none()
}

fn goal(s: &S) -> bool {
    s.proc.is_none() && !s.named && s.at_path.is_none() && s.trashed.is_none()
}

pub struct TrashModel {
    pub cfg: Cfg,
}

impl Model for TrashModel {
    type State = S;

    fn initial(&self) -> Vec<(S, String)> {
        vec![(
            S {
                at_path: Some(Tree { unpublished: None }),
                trashed: None,
                named: true,
                judged: None,
                proc: Some(Pc::Judge),
                lost: false,
                next_id: 0,
                edits_left: self.cfg.edits,
                kills: 0,
            },
            format!("{:?}: the tree holds nothing unpublished", self.cfg.shape),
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
            None if !goal(s) => {
                let mut t = s.clone();
                t.proc = Some(Pc::Judge);
                t.judged = None;
                out.push((t, "operator runs the verb again".into()));
                if s.trashed.is_some() {
                    let mut t = s.clone();
                    if t.trashed.is_some_and(|x| x.unpublished.is_some()) {
                        t.lost = true;
                    }
                    t.trashed = None;
                    out.push((
                        t,
                        "operator runs rwv doctor --fix: abandoned trash deleted".into(),
                    ));
                }
            }
            None => {}
        }
        let before_recheck = !matches!(s.proc, Some(Pc::Trash));
        let holds_work = self.cfg.shape == Shape::MemberRemove;
        if s.edits_left > 0 && before_recheck && holds_work {
            if let Some(tree) = s.at_path {
                let mut t = s.clone();
                t.at_path = Some(match tree.unpublished {
                    None => Tree {
                        unpublished: Some(t.next_id),
                    },
                    Some(_) => Tree { unpublished: None },
                });
                t.next_id += 1;
                t.edits_left -= 1;
                out.push((
                    t,
                    match tree.unpublished {
                        None => "operator commits in the tree, unpushed".into(),
                        Some(_) => "operator pushes the tree's commit".into(),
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
        if names_missing(&self.cfg, t) {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: "the weave names a tree that is gone".into(),
                recovery: None,
            });
        }
        v
    }

    fn terminal(&self, kind: &str) -> bool {
        kind != "RECOVERY-FAILS"
    }

    fn recovery(&self, t: &S) -> Option<Result<usize, Violation>> {
        if t.proc.is_some() || t.lost || names_missing(&self.cfg, t) {
            return None;
        }
        let mut s = t.clone();
        if let Some(tree) = s.at_path.as_mut() {
            tree.unpublished = None;
        }
        let mut n = 0;
        loop {
            if goal(&s) {
                return Some(Ok(n));
            }
            if n > 30 || s.lost || s.proc.is_none() && n > 0 {
                return Some(Err(Violation {
                    kind: "RECOVERY-FAILS",
                    key: "running the verb again, with the tree's work pushed, does not finish \
                          the removal"
                        .into(),
                    recovery: None,
                }));
            }
            if s.proc.is_none() {
                s.proc = Some(Pc::Judge);
                s.judged = None;
            }
            step(&self.cfg, &mut s);
            n += 1;
        }
    }

    fn pruned(&self, t: &S) -> bool {
        t.kills > self.cfg.kills
    }

    fn show(&self, s: &S) -> String {
        format!(
            "at_path {:?} trashed {:?} named {} proc {:?}",
            s.at_path, s.trashed, s.named, s.proc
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
